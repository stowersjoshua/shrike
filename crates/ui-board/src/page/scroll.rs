//! How a page scrolls: to a card, back to where it was, and not at all while cards come and go.

use gtk::prelude::*;
use model::TaskId;

use super::{PAD, Page, Place, Scrolled};

#[derive(Debug)]
pub struct Held {
    place: Place,
    adjustment: gtk::Adjustment,
    /// With their place and the distance from the upper edge of what is in view.
    cards: Vec<(TaskId, Place, f64)>,
}

impl Page {
    /// What moves up and down when the user scrolls in this place.
    pub fn upright(&self, place: Place) -> Option<gtk::Adjustment> {
        if self.shape.lanes_by.is_some() {
            return Some(self.sideways.vadjustment());
        }
        let cell = self.cell(place)?;
        let scroller = cell.ancestor(gtk::ScrolledWindow::static_type())?;
        Some(scroller.downcast::<gtk::ScrolledWindow>().ok()?.vadjustment())
    }

    /// Upper edge of what scrolls up and down in this place, in the coordinates of `root`.
    pub fn scroll_top(&self, root: &impl IsA<gtk::Widget>, place: Place) -> Option<f64> {
        let scroller = if self.shape.lanes_by.is_some() {
            self.sideways.clone().upcast()
        } else {
            self.cell(place)?.ancestor(gtk::ScrolledWindow::static_type())?
        };
        Some(f64::from(scroller.compute_bounds(root)?.y()))
    }

    pub fn sideways(&self) -> gtk::Adjustment {
        self.sideways.hadjustment()
    }

    /// Height of everything above a lane.
    fn lane_top(&self, lane: usize) -> i32 {
        self.lanes[..lane.min(self.lanes.len())]
            .iter()
            .map(|lane| lane.root.measure(gtk::Orientation::Vertical, -1).1)
            .sum()
    }

    /// Upper edge of a cell in what scrolls it.
    fn cell_top(&self, place: Place) -> f64 {
        if self.shape.lanes_by.is_none() {
            return 0.0;
        }
        let heading = self.lanes[place.lane].heading.as_ref();
        let heading = heading.map_or(0, |h| h.root.measure(gtk::Orientation::Vertical, -1).1);
        f64::from(self.lane_top(place.lane) + heading + PAD)
    }

    /// Height of everything that scrolls together with this place.
    fn extent(&self, place: Place) -> f64 {
        if self.shape.lanes_by.is_some() {
            return f64::from(self.lane_top(self.lanes.len()));
        }
        self.cell(place).map_or(0.0, |cell| f64::from(cell.content_height() + PAD))
    }

    /// Places that scroll by themselves.
    fn scrolling(&self) -> Vec<(Place, gtk::Adjustment)> {
        let last = if self.shape.lanes_by.is_some() { 1 } else { self.columns.len() };
        let places = (0..last).map(|column| Place { column, lane: 0 });
        places.filter_map(|place| Some((place, self.upright(place)?))).collect()
    }

    /// Whether something at this height in the coordinates of `root` is inside of what scrolls.
    /// Cards are also below the headings, where they cannot be seen.
    pub fn shows(&self, root: &gtk::Widget, place: Place, y: f64) -> bool {
        let page = self.upright(place).map(|adjustment| adjustment.page_size());
        let area = self.scroll_top(root, place).zip(page);
        area.is_some_and(|(top, height)| y >= top && y < top + height)
    }

    /// The first card that is not scrolled out at the top. Also right before the first layout.
    pub fn first_in_view(&self) -> Option<(Place, usize)> {
        let places = (0..self.lanes.len())
            .flat_map(|lane| (0..self.columns.len()).map(move |column| Place { column, lane }));
        let mut last = None;
        for place in places {
            let Some(cell) = self.cell(place).filter(|cell| cell.len() > 0) else { continue };
            let from = self.upright(place)?.value() - self.cell_top(place);
            let below = |index: &usize| {
                cell.rect(*index).is_some_and(|rect| f64::from(rect.y()) >= from.max(0.0))
            };
            if let Some(index) = (0..cell.len()).find(below) {
                return Some((place, index));
            }
            last = Some((place, cell.len() - 1));
        }
        last
    }

    /// Remembers which cards are in view and where.
    pub fn hold(&self) -> Vec<Held> {
        let mut held = Vec::new();
        for (place, adjustment) in self.scrolling() {
            let value = adjustment.value();
            // At the top one wants to see what arrives there.
            if value <= 0.0 {
                continue;
            }
            let mut cards = Vec::new();
            let lanes = if self.shape.lanes_by.is_some() { self.lanes.len() } else { 1 };
            for lane in 0..lanes {
                let columns = if self.shape.lanes_by.is_some() {
                    0..self.columns.len()
                } else {
                    place.column..place.column + 1
                };
                for column in columns {
                    let place = Place { column, lane };
                    let Some(cell) = self.cell(place) else { continue };
                    let top = self.cell_top(place);
                    let first = cell.gap_at((value - top) as f32);
                    let seen = (first..cell.len()).map_while(|index| {
                        let y = top + f64::from(cell.rect(index)?.y()) - value;
                        (y < adjustment.page_size()).then_some((cell.id_at(index)?, place, y))
                    });
                    cards.extend(seen);
                }
            }
            held.push(Held { place, adjustment, cards });
        }
        held
    }

    /// Scrolls so that the first card that is still there is where it was.
    pub fn release(&self, held: &[Held]) {
        for Held { place, adjustment, cards } in held {
            let value = cards.iter().find_map(|(id, card, y)| {
                let (found, index) = self.find(*id, self.spot(*card).as_ref())?;
                if found.column != card.column {
                    return None;
                }
                let top = self.cell(found)?.rect(index)?.y();
                Some(self.cell_top(found) + f64::from(top) - y)
            });
            scroll(adjustment, value.unwrap_or(adjustment.value()), self.extent(*place));
        }
    }

    /// Scrolls as little as possible to show a card and its column.
    pub fn reveal(&self, place: Place, index: usize) {
        let Some(rect) = self.cell(place).and_then(|cell| cell.rect(index)) else { return };
        let margin = f64::from(PAD);
        if let Some(adjustment) = self.upright(place) {
            let top = self.cell_top(place) + f64::from(rect.y());
            let bottom = top + f64::from(rect.height());
            let value = into_view(&adjustment, top - margin, bottom + margin);
            scroll(&adjustment, value, self.extent(place));
        }
        self.reveal_column(place.column);
    }

    pub fn reveal_column(&self, column: usize) {
        let Some(extent) = self.columns.get(column).map(|column| &column.extent) else { return };
        let adjustment = self.sideways();
        let Some(bounds) = extent.compute_bounds(&self.sideways) else { return };
        let left = adjustment.value() + f64::from(bounds.x());
        let right = left + f64::from(bounds.width());
        let margin = 12.0;
        adjustment.set_value(into_view(&adjustment, left - margin, right + margin));
    }

    /// Whether any of a column was in view while the page was this wide.
    pub fn had_in_view(&self, column: usize, width: f64) -> bool {
        let extent = self.columns.get(column).map(|column| &column.extent);
        extent.and_then(|extent| extent.compute_bounds(&self.sideways)).is_some_and(|bounds| {
            bounds.x() + bounds.width() > 0.0 && f64::from(bounds.x()) < width
        })
    }

    pub fn scrolled(&self) -> Scrolled {
        let key = |place: Place| {
            self.column_key(place.column).filter(|_| self.shape.lanes_by.is_none()).cloned()
        };
        let y = self.scrolling().into_iter().map(|(place, a)| (key(place), a.value())).collect();
        Scrolled { x: self.sideways().value(), y }
    }

    /// Goes back to an earlier state, also before the page was laid out for the first time.
    pub fn scroll_to(&self, to: &Scrolled) {
        for (place, adjustment) in self.scrolling() {
            let key = self.column_key(place.column).filter(|_| self.shape.lanes_by.is_none());
            if let Some(value) = to.y.get(&key.cloned()) {
                scroll(&adjustment, *value, self.extent(place));
            }
        }
        let width = self.columns.len() as f64 * 400.0;
        let adjustment = self.sideways();
        scroll(&adjustment, to.x, adjustment.upper().max(width));
    }
}

/// Sets the value and the new length at once. The length would otherwise be known only after the
/// layout, and the value be cut off before that.
fn scroll(adjustment: &gtk::Adjustment, value: f64, length: f64) {
    let page = adjustment.page_size();
    let length = length.max(page);
    // Before the first layout nothing is known about the page.
    let value = if page > 0.0 { value.clamp(0.0, length - page) } else { value.max(0.0) };
    let (step, jump) = (adjustment.step_increment(), adjustment.page_increment());
    adjustment.configure(value.round(), 0.0, length.max(value + page), step, jump, page);
}

fn into_view(adjustment: &gtk::Adjustment, from: f64, to: f64) -> f64 {
    let (value, page) = (adjustment.value(), adjustment.page_size());
    if from < value || to - from > page {
        from
    } else if to > value + page {
        to - page
    } else {
        value
    }
}
