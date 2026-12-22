//! Moving the cursor and the cards by keyboard, and the commands.
//!
//! The arrows with Ctrl move cards, as they move bars in the timeline. Shift with the arrows up
//! and down extends the selection, as in every list; to the left and right it has no such meaning
//! and moves cards as well.

use std::rc::Rc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gdk, glib};
use model::TaskId;
use model::query::Key;
use ui_kit::{Command, CommandGroup};

use crate::board::Board;
use crate::chips;
use crate::memory::Part;
use crate::moves::{Goal, Moving};
use crate::page::{Place, Press, Spot};

/// How long a reason stays on screen.
const REASON: Duration = Duration::from_secs(4);

type Card = (Place, usize);

pub fn install(board: &Rc<Board>) {
    let keys = gtk::EventControllerKey::new();
    let weak = Rc::downgrade(board);
    keys.connect_key_pressed(move |_, key, _, state| {
        let handled = weak.upgrade().is_some_and(|board| {
            // Buttons and pickers on the board have keys of their own.
            board.root.is_focus() && pressed(&board, key, state)
        });
        if handled { glib::Propagation::Stop } else { glib::Propagation::Proceed }
    });
    board.root.add_controller(keys);
}

fn pressed(board: &Board, key: gdk::Key, state: gdk::ModifierType) -> bool {
    let state = state & gtk::accelerator_get_default_mod_mask();
    let extend = state == gdk::ModifierType::SHIFT_MASK;
    if !state.is_empty() && !extend {
        return false;
    }
    let to = match key {
        gdk::Key::Up | gdk::Key::KP_Up | gdk::Key::k | gdk::Key::K => board.beside(0, -1),
        gdk::Key::Down | gdk::Key::KP_Down | gdk::Key::j | gdk::Key::J => board.beside(0, 1),
        gdk::Key::Left | gdk::Key::KP_Left if !extend => board.beside(-1, 0),
        gdk::Key::Right | gdk::Key::KP_Right if !extend => board.beside(1, 0),
        gdk::Key::Page_Up | gdk::Key::KP_Page_Up => board.page_away(-1.0),
        gdk::Key::Page_Down | gdk::Key::KP_Page_Down => board.page_away(1.0),
        gdk::Key::Home | gdk::Key::KP_Home => board.end_of_column(false),
        gdk::Key::End | gdk::Key::KP_End => board.end_of_column(true),
        gdk::Key::space if !extend => {
            if let Some(card) = board.cursor() {
                board.toggle(card);
            }
            return true;
        }
        // Not among the keys of the command, or menus would show this one.
        gdk::Key::KP_Enter if !extend => {
            board.open();
            return true;
        }
        gdk::Key::Menu if !extend => {
            board.menu_at_cursor();
            return true;
        }
        gdk::Key::F10 if extend => {
            board.menu_at_cursor();
            return true;
        }
        _ => return false,
    };
    match to {
        Some(card) if extend => board.extend_to(card),
        Some(card) => board.select_only(card),
        // At the end already. The key is still ours, or GTK would move the focus elsewhere.
        None => {}
    }
    true
}

/// Puts the cursor on the first card in view, so that keys have a place to start.
pub fn to_first_in_view(board: &Board) {
    if let Some(card) = board.page().and_then(|page| page.first_in_view()) {
        put_cursor(board, card);
    }
}

/// Puts the cursor on a card without selecting it. The board does not scroll for it: the user did
/// not ask for this, and may have just come back to this place.
pub fn put_cursor(board: &Board, card: Card) {
    if let Some((id, spot)) = board.identify(card) {
        let ids = board.shared.context.selection.ids();
        board.pointing.set(true);
        board.select(ids, id, spot);
        board.pointing.set(false);
    }
}

pub fn commands(board: &Rc<Board>) -> Vec<Command> {
    let with_card = {
        let weak = Rc::downgrade(board);
        move || weak.upgrade().is_some_and(|b| b.shared.context.selection.cursor().is_some())
    };
    let can_add = {
        let weak = Rc::downgrade(board);
        move || {
            weak.upgrade()
                .is_some_and(|b| b.cursor_column().is_some_and(|key| b.draft_in(&key).is_some()))
        }
    };
    let command =
        |id, title: &str, group, run: fn(&Board)| Command::new(id, title, group, board.call(run));
    let tasks = CommandGroup::Tasks;
    let view = CommandGroup::View;
    vec![
        command("move-card-right", "Move cards to the next column", tasks, |b| {
            b.in_turn(|b| b.shift(1))
        })
        .keys(&["<Control>Right", "<Shift>Right"])
        .also("status drag board")
        .when(with_card.clone()),
        command("move-card-left", "Move cards to the previous column", tasks, |b| {
            b.in_turn(|b| b.shift(-1))
        })
        .keys(&["<Control>Left", "<Shift>Left"])
        .also("status drag board")
        .when(with_card.clone()),
        command("move-card-up", "Move cards up", tasks, |b| b.in_turn(|b| b.raise(-1)))
            .keys(&["<Control>Up"])
            .also("order rank board")
            .when(with_card.clone()),
        command("move-card-down", "Move cards down", tasks, |b| b.in_turn(|b| b.raise(1)))
            .keys(&["<Control>Down"])
            .also("order rank board")
            .when(with_card.clone()),
        command("pick-task", "Select or deselect", tasks, |b| {
            if let Some(card) = b.cursor() {
                b.toggle(card);
            }
        })
        .keys(&["x"])
        .when(with_card),
        command("select-all", "Select all tasks", tasks, Board::select_all).keys(&["<Control>a"]),
        // The same key as in the table.
        command("add-here", "Add a task in this column", tasks, |b| {
            if let Some(column) = b.cursor_column() {
                b.press(Press::Add(column));
            }
        })
        .keys(&["n"])
        .also("new create")
        .when(can_add),
        command("collapse-column", "Collapse or show the column", view, Board::collapse)
            .keys(&["minus"])
            .also("hide expand"),
        command("group-by", "Group by…", view, chips::choose_group)
            .keys(&["g"])
            .also("columns status assignee importance field"),
        command("board-lanes", "Divide the board into lanes…", view, chips::choose_lanes)
            .also("swimlanes rows"),
    ]
}

impl Board {
    // Moving the cursor

    fn first_card(&self) -> Option<Card> {
        let page = self.page()?;
        let places = (0..page.lanes_len())
            .flat_map(|lane| (0..page.columns_len()).map(move |column| Place { column, lane }));
        places
            .into_iter()
            .find(|place| page.cell(*place).is_some_and(|cell| cell.len() > 0))
            .map(|place| (place, 0))
    }

    pub fn identify(&self, (place, index): Card) -> Option<(TaskId, Spot)> {
        let page = self.page()?;
        Some((page.cell(place)?.id_at(index)?, page.spot(place)?))
    }

    /// The card next to the cursor in this direction. If the card of the cursor is gone, its old
    /// place counts.
    fn beside(&self, right: isize, down: isize) -> Option<Card> {
        let page = self.page()?;
        let Some((place, index)) = self.cursor() else {
            let (place, index) = self.last.get();
            let len = page.cell(place).map_or(0, crate::cell::Cell::len);
            return match len {
                0 => self.first_card(),
                len => Some((place, index.min(len - 1))),
            };
        };
        let filled = |place: Place| page.cell(place).map(|c| c.len()).filter(|len| *len > 0);
        if down != 0 {
            let len = filled(place)?;
            if let Some(next) = index.checked_add_signed(down).filter(|next| *next < len) {
                return Some((place, next));
            }
            let mut lane = place.lane;
            loop {
                lane = lane.checked_add_signed(down).filter(|lane| *lane < page.lanes_len())?;
                let next = Place { lane, ..place };
                if let Some(len) = filled(next) {
                    return Some((next, if down > 0 { 0 } else { len - 1 }));
                }
            }
        }
        let root = self.root.upcast_ref::<gtk::Widget>();
        let bounds = page.card_bounds(root, place, index)?;
        let middle = bounds.y() + bounds.height() / 2.0;
        let mut column = place.column;
        loop {
            column =
                column.checked_add_signed(right).filter(|column| *column < page.columns_len())?;
            let next = Place { column, ..place };
            let Some(len) = filled(next) else { continue };
            // The card at the same height, as the eye would look for it.
            let cell = page.cell(next)?;
            let y = root.compute_point(cell, &gtk::graphene::Point::new(0.0, middle))?.y();
            let nearest =
                (0..len).find(|at| cell.rect(*at).is_some_and(|rect| y < rect.y() + rect.height()));
            return Some((next, nearest.unwrap_or(len - 1)));
        }
    }

    fn page_away(&self, pages: f32) -> Option<Card> {
        let page = self.page()?;
        let (place, index) = self.cursor().or_else(|| self.first_card())?;
        let cell = page.cell(place)?;
        let step = page.upright(place)?.page_size() as f32 * 0.9;
        let to = cell.rect(index)?.y() + step * pages;
        let nearest = (0..cell.len())
            .take_while(|at| cell.rect(*at).is_some_and(|rect| rect.y() <= to.max(0.0)))
            .last();
        Some((place, nearest.unwrap_or(0)))
    }

    fn end_of_column(&self, last: bool) -> Option<Card> {
        let page = self.page()?;
        let (place, _) = self.cursor().or_else(|| self.first_card())?;
        let len = page.cell(place)?.len();
        Some((place, if last { len.checked_sub(1)? } else { 0 }))
    }

    // Selecting

    pub fn select_only(&self, card: Card) {
        if let Some((id, key)) = self.identify(card) {
            self.pivot.set(Some(id));
            self.select(vec![id], id, key);
        }
    }

    pub fn toggle(&self, card: Card) {
        let Some((id, key)) = self.identify(card) else { return };
        let mut ids = self.shared.context.selection.ids();
        match ids.iter().position(|other| *other == id) {
            Some(at) => {
                ids.remove(at);
            }
            None => ids.push(id),
        }
        self.pivot.set(Some(id));
        self.select(ids, id, key);
    }

    /// Selects everything from where the selection began up to this card, if that is in the same
    /// column. From another column it adds the card.
    pub fn extend_to(&self, card: Card) {
        let (Some(page), Some((id, key))) = (self.page(), self.identify(card)) else { return };
        let Some(cell) = page.cell(card.0) else { return };
        let began = self.pivot.get().or(self.shared.context.selection.cursor());
        let range = began.and_then(|id| cell.find(id)).map(|from| {
            let (low, high) = (from.min(card.1), from.max(card.1));
            cell.ids()[low..=high].to_vec()
        });
        let ids = range.unwrap_or_else(|| {
            let mut ids = self.shared.context.selection.ids();
            if !ids.contains(&id) {
                ids.push(id);
            }
            ids
        });
        if self.pivot.get().is_none() {
            self.pivot.set(began);
        }
        self.select(ids, id, key);
    }

    fn select_all(&self) {
        let Some(page) = self.page() else { return };
        let mut seen = std::collections::HashSet::new();
        let ids: Vec<_> =
            page.cells().flat_map(|cell| cell.ids()).filter(|id| seen.insert(*id)).collect();
        let selection = &self.shared.context.selection;
        let cursor = selection.cursor().filter(|id| ids.contains(id)).or(ids.first().copied());
        selection.set(ids, cursor);
    }

    // Moving cards

    /// The selected cards, or the one under the cursor.
    fn moving(&self) -> Vec<Moving> {
        if let Some(card) = self.cursor() {
            return self.moving_with(card);
        }
        // Its column may be collapsed.
        let cursor = self.shared.cursor.borrow().clone();
        let known = cursor.filter(|(id, _)| self.shared.context.data.task(*id).is_some());
        known.map(|(id, from)| Moving { id, from }).into_iter().collect()
    }

    /// Moves the cards to the nearest column on that side which takes them. Each stays in its lane:
    /// changing that as well is not what the key says.
    fn shift(&self, step: isize) {
        let (Some(page), moving) = (self.page(), self.moving()) else { return };
        let spot = self.shared.cursor.borrow().as_ref().map(|(_, spot)| spot.clone());
        let Some(mut column) = spot.and_then(|spot| page.column_of(&spot.column)) else { return };
        let lane = self.cursor().map_or(0, |(place, _)| place.lane);
        let mut refused = None;
        while let Some(next) =
            column.checked_add_signed(step).filter(|next| *next < page.columns_len())
        {
            column = next;
            let goal = Goal { column, lane: None };
            match self.refusal(&moving, goal) {
                None => {
                    if let Some(first) = moving.first() {
                        let cursor = self.shared.context.selection.cursor();
                        self.follow(cursor.unwrap_or(first.id));
                    }
                    self.move_cards(&moving, goal, None);
                    return;
                }
                Some(reason) => {
                    refused.get_or_insert((Place { column, lane }, reason));
                }
            }
        }
        if let Some((place, reason)) = refused {
            page.reveal_column(place.column);
            self.explain(place, &reason);
        }
    }

    /// Moves the cards up or down in their column, and from the edge of a lane into the next one.
    /// Selected cards elsewhere stay: up and down must not bring them into this column.
    fn raise(&self, step: isize) {
        let (Some(page), Some((place, _))) = (self.page(), self.cursor()) else { return };
        let mut moving = self.moving();
        moving.retain(|card| Some(&card.from) == page.spot(place).as_ref());
        let Some(cell) = page.cell(place) else { return };
        let here: Vec<usize> = moving.iter().filter_map(|card| cell.find(card.id)).collect();
        let (Some(first), Some(last)) = (here.iter().min(), here.iter().max()) else { return };
        let at_edge = if step < 0 { *first == 0 } else { *last + 1 == cell.len() };
        if at_edge {
            let lanes = page.lanes_len();
            let next = place.lane.checked_add_signed(step).filter(|lane| *lane < lanes);
            let Some(lane) = next else { return };
            let next = Place { lane, ..place };
            if let Some(reason) = self.refusal(&moving, next.into()) {
                self.explain(next, &reason);
                return;
            }
            let end = page.cell(next).map_or(0, crate::cell::Cell::len);
            let gap = if step < 0 { end } else { 0 };
            self.follow_cursor();
            let ordered = self.sorted_by().is_none();
            self.move_cards(&moving, next.into(), ordered.then_some(gap));
            return;
        }
        if let Some(reason) = self.sorted_by() {
            self.explain(place, &format!("{reason}."));
            return;
        }
        let gap = if step < 0 { *first - 1 } else { *last + 2 };
        self.follow_cursor();
        self.move_cards(&moving, place.into(), Some(gap));
    }

    fn follow_cursor(&self) {
        if let Some(id) = self.shared.context.selection.cursor() {
            self.follow(id);
        }
    }

    /// Says for a few seconds why something is not possible.
    fn explain(&self, place: Place, reason: &str) {
        self.announce(reason);
        let Some(page) = self.page() else { return };
        let Some(cell) = page.cell(place) else { return };
        cell.set_refusal(Some(reason));
        let cell = cell.downgrade();
        let done = self.call(move |board| {
            // A drag has reasons of its own.
            if let Some(cell) = cell.upgrade()
                && board.drag.borrow().is_none()
            {
                cell.set_refusal(None);
            }
        });
        glib::timeout_add_local_once(REASON, done);
    }

    /// The column that the keyboard is in, also if there is no card.
    fn cursor_column(&self) -> Option<Key> {
        let page = self.page()?;
        let cursor = self.shared.cursor.borrow().as_ref().map(|(_, spot)| spot.column.clone());
        let key = cursor.filter(|key| page.column_of(key).is_some());
        key.or_else(|| page.column_key(self.last.get().0.column).cloned())
    }

    fn collapse(&self) {
        if let (Some(plan), Some(key)) = (self.plan(), self.cursor_column()) {
            self.remember(|memory| {
                memory.toggle(Part::Column, plan.by, &key);
            });
        }
    }
}
