//! Work that waits until the first picture of a board is on screen.

use std::collections::HashSet;
use std::rc::Weak;
use std::time::{Duration, Instant};

use gtk::glib;
use model::TaskId;

use crate::board::Board;

/// Work in the background stops after this long, to leave time for the next frame.
const SLICE: Duration = Duration::from_millis(2);
/// Lets the first pictures of a board appear before the comments are counted.
const COUNT_AFTER: Duration = Duration::from_millis(20);

impl Board {
    /// Counts lines exactly while there is nothing else to do, so that scroll bars are right.
    pub fn measure_later(&self) {
        if self.measuring.get() {
            return;
        }
        let Some(page) = self.page() else { return };
        let mut waiting: Vec<TaskId> = page
            .cells()
            .flat_map(|cell| cell.items())
            .filter(|item| !item.exact)
            .map(|item| item.id)
            .collect();
        if waiting.is_empty() {
            return;
        }
        self.measuring.set(true);
        let weak = self.this.clone();
        glib::idle_add_local_full(glib::Priority::LOW, move || {
            let Some(board) = weak.upgrade() else { return glib::ControlFlow::Break };
            let until = Instant::now() + SLICE;
            let shared = &board.shared;
            while Instant::now() < until {
                let Some(id) = waiting.pop() else {
                    board.measuring.set(false);
                    if let Some(page) = board.page() {
                        page.resize(|item| {
                            if !item.exact
                                && let Some(count) = shared.measurer.known(item.id)
                            {
                                item.lines = count;
                                item.exact = true;
                            }
                        });
                    }
                    return glib::ControlFlow::Break;
                };
                if let Some(task) = shared.context.data.task(id) {
                    shared.measurer.exact(&board.root, id, &task.title);
                }
            }
            glib::ControlFlow::Continue
        });
    }

    pub fn count_later(&self) {
        if !self.counting.replace(true) {
            let weak = self.this.clone();
            glib::timeout_add_local_once(COUNT_AFTER, move || {
                glib::spawn_future_local(Self::count_comments(weak));
            });
        }
    }

    /// Finds out how many comments the cards in view have, one card after the other.
    async fn count_comments(weak: Weak<Self>) {
        loop {
            let Some(board) = weak.upgrade() else { return };
            let wanted = board.shared.source.take_wanted();
            if wanted.is_empty() {
                board.counting.set(false);
                return;
            }
            let in_view = board.page().map(|page| page.in_view()).unwrap_or_default();
            let backend = board.shared.context.data.backend().clone();
            drop(board);
            let mut changed = HashSet::new();
            for id in wanted {
                let reply =
                    if in_view.contains(&id) { Some(backend.detail(id).await) } else { None };
                let Some(board) = weak.upgrade() else { return };
                match reply {
                    Some(Ok(detail)) => {
                        if board.shared.source.set_comments(id, detail.comments.len()) {
                            changed.insert(id);
                        }
                    }
                    // It scrolled away, or was deleted a moment ago.
                    Some(Err(_)) | None => board.shared.source.forget(id),
                }
            }
            if let Some(board) = weak.upgrade()
                && !changed.is_empty()
                && let Some(page) = board.page()
            {
                page.resize(|item| {
                    if changed.contains(&item.id)
                        && let Some(facts) = board.shared.source.facts(item.id)
                    {
                        item.details = facts.has_details();
                    }
                });
                page.cells().for_each(crate::cell::Cell::refresh);
            }
        }
    }
}
