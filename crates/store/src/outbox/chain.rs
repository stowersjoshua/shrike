//! The edits of one slot as a list, from the first to the last one, however they were replaced,
//! undone and made again.

use rusqlite::params;

use crate::error::Result;
use crate::intent::{Entry, IntentState, Slot, Value, entries};
use crate::outbox::same_value;
use crate::record::{self, value};
use crate::tx::Tx;

impl Tx<'_> {
    /// Prepares taking an edit away from below the next one of its slot that stays: that one now
    /// builds on what this one was made on. Returns it, if there is one.
    pub(super) fn hand_on(&mut self, entry: &Entry) -> Result<Option<Entry>> {
        for mut next in self.later_of(entry)? {
            if self.in_force(&next)? {
                // Otherwise someone else changed the value in between. Wrike decides on places,
                // so those never match.
                if entry.slot == Slot::Place || same_value(&next.seen, &self.wanted(entry)) {
                    next.seen = self.made_on(entry)?;
                    self.set_seen(next.id, &next.seen)?;
                }
                return Ok(Some(next));
            }
        }
        Ok(None)
    }

    /// What an edit was made on, without the edits right below it that were undone since.
    fn made_on(&self, entry: &Entry) -> Result<Value> {
        let mut found = entry.seen.clone();
        let order = self.in_order(entry)?;
        for below in order.iter().rev().skip_while(|e| e.id != entry.id).skip(1) {
            if entry.slot == Slot::Place || self.in_force(below)? {
                break;
            }
            if same_value(&self.wanted(below), &found) {
                found = below.seen.clone();
            }
        }
        Ok(found)
    }

    /// All edits of the same slot, also the ones that are gone.
    pub(super) fn in_order(&self, entry: &Entry) -> Result<Vec<Entry>> {
        let (kind, lid) = entry.entity.code();
        let all = entries(
            self.conn,
            "WHERE o.entity_kind = ?1 AND o.entity = ?2 AND o.slot = ?3",
            params![kind, lid, entry.slot.key()],
        )?;
        let mut order: Vec<Entry> = Vec::with_capacity(all.len());
        for next in all {
            // What was placed below an older edit counts as made just before it.
            let above = order.iter().rposition(|e| Some(e.id) == next.replaced_by);
            order.insert(above.unwrap_or(order.len()), next);
        }
        Ok(order)
    }

    /// The edits of the same slot that count as made after this one.
    pub(super) fn later_of(&self, entry: &Entry) -> Result<Vec<Entry>> {
        let mut order = self.in_order(entry)?;
        let at = order.iter().position(|e| e.id == entry.id).map_or(order.len(), |at| at + 1);
        let gone = |e: &Entry| matches!(e.state, IntentState::Canceled | IntentState::Discarded);
        Ok(order.split_off(at).into_iter().filter(|e| !gone(e)).collect())
    }

    /// Whether the user made this edit, or made it again, and it is not undone now.
    pub(super) fn in_force(&self, entry: &Entry) -> Result<bool> {
        // An undo is a batch as well, and can be undone. Going down from the batch of the edit
        // finds what it undid, going up finds what undid it.
        let sql = "WITH RECURSIVE
             down(id) AS (SELECT id FROM batch WHERE undone_by = ?1
                          UNION ALL SELECT b.id FROM batch b JOIN down d ON b.undone_by = d.id),
             up(id) AS (SELECT undone_by FROM batch WHERE id = ?1
                        UNION ALL SELECT b.undone_by FROM batch b JOIN up u ON b.id = u.id)
             SELECT (SELECT count(*) FROM down) % 2 = 0 AND (SELECT count(id) FROM up) % 2 = 0";
        if !value(self.conn, sql, [entry.batch])?.unwrap_or(false) {
            return Ok(false);
        }
        // If a redo made the edit again after this one, that one counts instead.
        let sql = "WITH RECURSIVE up(id, depth) AS (
               SELECT undone_by, 1 FROM batch WHERE id = ?1
               UNION ALL SELECT b.undone_by, depth + 1 FROM batch b JOIN up u ON b.id = u.id)
             SELECT id FROM up WHERE depth % 2 = 0 AND id IS NOT NULL";
        let redone: Vec<i64> =
            record::collect(self.conn, sql, [entry.batch], |row| Ok(row.get(0)?))?;
        Ok(redone.is_empty()
            || !self.later_of(entry)?.iter().any(|later| redone.contains(&later.batch)))
    }
}
