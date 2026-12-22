//! The card the keyboard is on, and the selection around it.

use std::collections::HashSet;
use std::time::Duration;

use adw::prelude::*;
use gtk::{accessible, glib};
use model::TaskId;
use model::query::Key;

use crate::board::Board;
use crate::keys;
use crate::page::{Page, Place, Spot};

/// The selected tasks and the cursor.
type Selected = (Vec<TaskId>, Option<TaskId>);

/// What was selected before cards of it went away, and what was left. Undo brings the cards back.
#[derive(Debug)]
pub struct Hidden {
    before: Selected,
    after: Selected,
}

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
            self.follow.set((!self.pointing.get()).then_some(cursor));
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
            self.on.set(self.shared.cursor.borrow().as_ref().map(|(id, _)| *id));
        }
        self.update_looks();
        self.reveal_followed();
        self.tell_cursor();
    }

    /// Lets go of cards that were on the board and are not on it any more, because they are done or
    /// deleted, or the filter hides them now: keys must not change what nobody sees. `now` are all
    /// that are on it. A task that never was there may be selected, such as one from a search.
    ///
    /// Returns whether the next card is to take the place of the cursor.
    pub fn forget_hidden(&self, now: HashSet<TaskId>) -> bool {
        let before = self.shown.replace(now.clone());
        let is_gone = |id: TaskId| before.contains(&id) && !now.contains(&id);
        let was_on_it = self.on.get().is_some_and(is_gone);
        // A key or a drag took it to another column. The keyboard goes there too, and to no card:
        // the same key again would move one that the user has not looked at.
        let moved_to = was_on_it.then(|| self.column_moved_to()).flatten();
        if let Some(column) = moved_to {
            self.follow.set(None);
            self.last.set((Place { column, ..self.last.get().0 }, 0));
        }
        self.pivot.set(self.pivot.get().filter(|id| !is_gone(*id)));
        if was_on_it {
            self.on.set(None);
            self.waiting.borrow_mut().clear();
        }
        let selection = &self.shared.context.selection;
        let before = self.selected();
        selection.retain(|id| !is_gone(id));
        let after = self.selected();
        if before != after {
            self.hidden.replace(Some(Hidden { before, after }));
        }
        was_on_it && moved_to.is_none() && selection.cursor().is_none()
    }

    /// The column of the cursor, if that is not the one where its card was last.
    fn column_moved_to(&self) -> Option<usize> {
        let spot = self.shared.cursor.borrow().as_ref().map(|(_, spot)| spot.clone())?;
        let column = self.page()?.column_of(&spot.column)?;
        (column != self.last.get().0.column).then_some(column)
    }

    /// Puts the cursor where it was last, on the card that is there now. It is not selected.
    pub fn cursor_to_next(&self) {
        let (place, index) = self.last.get();
        let len = self.page().and_then(|page| Some(page.cell(place)?.len())).unwrap_or(0);
        let Some(last) = len.checked_sub(1) else { return };
        keys::put_cursor(self, (place, index.min(last)));
        if let Some(hidden) = self.hidden.borrow_mut().as_mut() {
            hidden.after = self.selected();
        }
    }

    /// Selects cards again that are back, unless something else was selected meanwhile.
    pub fn select_returned(&self) {
        let Some(hidden) = self.hidden.take() else { return };
        if hidden.after != self.selected() {
            return;
        }
        let (ids, cursor) = &hidden.before;
        if ids.iter().chain(cursor).all(|id| self.shown.borrow().contains(id)) {
            self.shared.context.selection.set(ids.clone(), *cursor);
        } else {
            self.hidden.replace(Some(hidden));
        }
    }

    fn selected(&self) -> Selected {
        let selection = &self.shared.context.selection;
        (selection.ids(), selection.cursor())
    }

    /// The card may be in another column now.
    pub fn cursor_after_update(&self, page: &Page) {
        let found = self.cursor();
        if let Some((place, index)) = found {
            self.last.set((place, index));
            self.on.set(self.shared.cursor.borrow().as_ref().map(|(id, _)| *id));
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

    /// The board has less room than `before`, as when a task opens beside it. The card with the
    /// cursor, often that very task, stays in view if it was.
    pub fn narrowed(&self, before: f64) {
        let keep = self.call(move |board| {
            let (Some((place, _)), Some(page)) = (board.cursor(), board.page()) else { return };
            if board.drag.borrow().is_none() && page.had_in_view(place.column, before) {
                page.reveal_column(place.column);
            }
        });
        // Not while GTK gives everything its new place.
        self.root.add_tick_callback(move |_, _| {
            keep();
            glib::ControlFlow::Break
        });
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
