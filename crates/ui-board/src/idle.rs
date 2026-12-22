//! Work that waits until the first picture of a board is on screen.

use std::time::{Duration, Instant};

use gtk::glib;
use model::TaskId;

use crate::board::Board;

/// Work in the background stops after this long, to leave time for the next frame.
const SLICE: Duration = Duration::from_millis(2);

impl Board {
    /// Measures titles exactly while there is nothing else to do, so that scroll bars are right.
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
                                && let Some(height) = shared.measurer.known(item.id)
                            {
                                item.title = height;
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
}
