//! The card the keyboard is on, and the selection around it.

use std::time::Duration;

use adw::prelude::*;
use gtk::{accessible, glib};
use model::TaskId;
use model::query::Key;

use crate::board::Board;
use crate::keys;
use crate::page::{Page, Place, Spot};

impl Board {
    /// The card the cursor is on, if it is on the board and its column is open.
    pub fn cursor(&self) -> Option<(Place, usize)> {
        let cursor = self.shared.cursor.borrow().clone();
        let (id, spot) = cursor?;
        self.page()?.find(id, Some(&spot))
    }

    /// Selects tasks and puts the cursor on one of them, on the card in this spot.
    pub fn select(&self, ids: Vec<TaskId>, cursor: TaskId, spot: Spot) {
        // Steps that wait were meant for the card before.
        self.waiting.borrow_mut().clear();
        let before = self.shared.cursor.replace(Some((cursor, spot)));
        let selection = &self.shared.context.selection;
        if selection.cursor() != Some(cursor) || before != *self.shared.cursor.borrow() {
            self.follow.set(Some(cursor).filter(|_| !self.pointing.get()));
        }
        selection.set(ids, Some(cursor));
        // Also if only the spot is another one, of which the selection knows nothing.
        self.cursor_moved();
    }

    pub fn selection_changed(&self) {
        let id = self.shared.context.selection.cursor();
        let known = self.shared.cursor.borrow().as_ref().map(|(id, _)| *id);
        if id != known {
            let spot = id.and_then(|id| {
                let page = self.page()?;
                let (place, _) = page.find(id, None)?;
                page.spot(place)
            });
            let nowhere = Spot { column: Key::Empty, lane: None };
            self.shared.cursor.replace(id.map(|id| (id, spot.unwrap_or(nowhere))));
            self.follow.set(id.filter(|_| !self.pointing.get()));
        }
        self.cursor_moved();
    }

    fn cursor_moved(&self) {
        if let Some(at) = self.cursor() {
            self.last.set(at);
        }
        self.update_looks();
        self.reveal_followed();
        self.tell_cursor();
    }

    /// The card may be in another column now.
    pub fn cursor_after_update(&self, page: &Page) {
        let found = self.cursor();
        if let Some((place, index)) = found {
            self.last.set((place, index));
            if let (Some(cursor), Some(spot)) =
                (self.shared.cursor.borrow_mut().as_mut(), page.spot(place))
            {
                cursor.1 = spot;
            }
        }
        self.update_looks();
        self.tell_cursor();
    }

    pub fn update_looks(&self) {
        let Some(page) = self.page() else { return };
        page.cells().for_each(crate::cell::Cell::update_looks);
        // Without a card to put a frame around, its column shows where the keyboard is: the card
        // is in a collapsed column, was finished and is hidden now, or there is none yet.
        let bare = self.shared.focused.get() && self.cursor().is_none();
        page.mark_focus(bare.then(|| {
            let spot = self.shared.cursor.borrow().as_ref().map(|(_, spot)| spot.clone());
            let last = self.last.get().0;
            let column = spot.and_then(|spot| page.column_of(&spot.column));
            let column = column.unwrap_or(last.column);
            Place { column, ..last }
        }));
    }

    /// Puts the cursor on the first card in view, now or when there is one, if it is nowhere yet.
    /// The keyboard needs a place to start.
    pub fn start_cursor(&self) {
        self.needs_cursor.set(true);
        self.find_start();
    }

    pub fn find_start(&self) {
        let ready = self.page().is_some_and(|page| page.cells().any(|cell| cell.len() > 0));
        if ready && self.needs_cursor.take() && self.shared.context.selection.cursor().is_none() {
            keys::to_first_in_view(self);
        }
    }

    pub fn follow(&self, id: TaskId) {
        self.follow.set(Some(id));
    }

    /// Scrolls to the task that is to be followed, now or when it has a card.
    pub fn reveal_followed(&self) {
        let (Some(id), Some(page)) = (self.follow.get(), self.page()) else { return };
        if self.stale.get() || self.drag.borrow().is_some() {
            return;
        }
        let spot = self.shared.cursor.borrow().as_ref().map(|(_, spot)| spot.clone());
        let Some((place, index)) = page.find(id, spot.as_ref()) else { return };
        if page.is_laid_out() {
            self.follow.set(None);
            page.reveal(place, index);
        } else if self.root.is_mapped() {
            let again = self.call(Self::reveal_followed);
            self.root.add_tick_callback(move |_, _| {
                again();
                glib::ControlFlow::Break
            });
        }
    }

    /// Tells screen readers which card the cursor is on. Its widget may not exist before the next
    /// frame.
    fn tell_cursor(&self) {
        let tell = self.call(|board| {
            let id = board.shared.cursor.borrow().as_ref().map(|(id, _)| *id);
            let card = board.cursor().zip(id).and_then(|((place, _), id)| {
                let page = board.page()?;
                page.cell(place)?.card(id)
            });
            match card {
                Some(card) => board
                    .root
                    .update_relation(&[accessible::Relation::ActiveDescendant(card.upcast_ref())]),
                None => board.root.reset_relation(gtk::AccessibleRelation::ActiveDescendant),
            }
        });
        glib::timeout_add_local_once(Duration::from_millis(30), tell);
    }
}
