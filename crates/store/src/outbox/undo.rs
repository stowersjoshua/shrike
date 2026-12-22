//! Undo and redo, in any order and however far the edits got on their way to Wrike.
//!
//! The edits of one slot form a list. Taking one out makes the next one that stays build on what
//! the lost one was made on, so a slot always shows the last edit that was not undone.

use jiff::Timestamp;
use model::{Edit, EditId, Receipt, UndoToken};
use rusqlite::{Connection, params};

use super::{Made, same_value};
use crate::error::{Result, StoreError, invalid};
use crate::intent::{Entity, Entry, IntentState, Slot, Value, entries, entry, inverse};
use crate::record::{self, exists, run, value};
use crate::tx::Tx;

/// The action in which the user first made an edit, if this one takes it back or makes it again.
/// Later actions have higher numbers.
pub(crate) fn first_made(conn: &Connection, entry: &Entry) -> Result<i64> {
    let sql = "WITH RECURSIVE down(id) AS (
                 VALUES (?1)
                 UNION ALL SELECT b.id FROM batch b JOIN down d ON b.undone_by = d.id)
               SELECT min(id) FROM down";
    Ok(value(conn, sql, [entry.batch])?.unwrap_or(entry.batch))
}

impl Tx<'_> {
    /// Reverts a batch. Unsent edits vanish, others are reversed by new edits.
    /// The returned token undoes the undo.
    pub fn undo(&mut self, token: UndoToken, now: Timestamp) -> Result<Receipt> {
        self.step(|tx| {
            let row = record::collect(
                tx.conn,
                "SELECT label, undone_by IS NOT NULL FROM batch WHERE id = ?1",
                [token.0],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?)),
            )?;
            let (label, undone) = row.into_iter().next().ok_or(StoreError::NotFound)?;
            if undone {
                return invalid("This change was already undone.");
            }
            let batch = tx.new_batch(&label, now)?;
            run(tx.conn, "UPDATE batch SET undone_by = ?2 WHERE id = ?1", [token.0, batch])?;

            let mut made = entries(tx.conn, "WHERE o.batch = ?1", [token.0])?;
            let again = entries(tx.conn, "WHERE o.canceled_by = ?1", [token.0])?;
            let touched: Vec<(Entity, Slot)> =
                made.iter().chain(&again).map(|e| (e.entity, e.slot)).collect();
            made.reverse();
            tx.entries_in_link_order(&mut made)?;
            let places: Vec<Entry> = made.iter().chain(&again).cloned().collect();
            let mut new = Made::default();
            // A folder goes only once nothing is in it, and nothing goes into one that is not there.
            // So what can be deleted again and every folder that can come back is first.
            let mut later = Vec::new();
            for old in &again {
                let is_done = matches!(
                    old.edit,
                    Edit::DeleteTask(_) | Edit::DeleteFolder(_) | Edit::CreateFolder(_)
                ) && made.iter().all(|other| other.entity != old.entity)
                    && match tx.make_again(old, &again, batch, now, &mut new) {
                        Err(StoreError::Invalid(_) | StoreError::NotFound) => false,
                        other => other.map(|()| true)?,
                    };
                if !is_done {
                    later.push(old);
                }
            }
            let mut full = Vec::new();
            for old in &made {
                // An earlier step may have changed it.
                let old = entry(tx.conn, old.id)?;
                match tx.check_vanishing(&old) {
                    Err(StoreError::Invalid(_)) => full.push(old),
                    other => other.and_then(|()| tx.take_back(&old, batch, now))?,
                }
            }
            let deletes = |old: &&Entry| matches!(old.edit, Edit::DeleteFolder(_));
            let (mut deleted, rest): (Vec<_>, Vec<_>) = later.into_iter().partition(deletes);
            for old in rest {
                tx.make_again(old, &again, batch, now, &mut new)?;
            }
            // Folders can be in each other. The last one that is not empty stops all of it.
            while let Some(old) = full.first() {
                let at = full.iter().position(|old| tx.check_vanishing(old).is_ok()).unwrap_or(0);
                if at == 0 && tx.check_vanishing(old).is_err() && !deleted.is_empty() {
                    tx.make_again(deleted.remove(0), &again, batch, now, &mut new)?;
                    continue;
                }
                let old = entry(tx.conn, full.remove(at).id)?;
                tx.take_back(&old, batch, now)?;
            }
            for old in deleted {
                tx.make_again(old, &again, batch, now, &mut new)?;
            }
            tx.settle_redo(token.0, &touched, batch, now)?;
            tx.check_places(&places)?;
            Ok(new.receipt(batch))
        })
    }

    /// Makes an edit again that the undone action had taken out.
    fn make_again(
        &mut self,
        old: &Entry,
        again: &[Entry],
        batch: i64,
        now: Timestamp,
        new: &mut Made,
    ) -> Result<()> {
        if let Some(origin) = self.origin(old)? {
            // Earlier edits may have been undone since, so it goes back further now.
            return self.reverse(&origin, batch, now);
        }
        let entity = old.creates().then_some(old.entity);
        let edit = self.where_it_was(old, again)?;
        new.note(self.push(&edit, batch, now, entity, None)?);
        Ok(())
    }

    /// Undoing an edit that changed nothing leaves no trace in the outbox, and edits below it can
    /// be undone before it is made again. So look at the edits themselves in the end.
    fn settle_redo(
        &mut self,
        token: i64,
        touched: &[(Entity, Slot)],
        batch: i64,
        now: Timestamp,
    ) -> Result<()> {
        let (redone, undone) = (self.edits_behind(token, 1)?, self.edits_behind(token, 0)?);
        for entry in undone {
            if !touched.contains(&(entry.entity, entry.slot)) {
                self.take_back(&entry, batch, now)?;
            }
        }
        for entry in redone {
            // Wrike decides on places, so they never look like what was asked for.
            if entry.slot == Slot::Place || self.is_below_newer(&entry)? {
                continue;
            }
            self.settle()?;
            let shown = self.shown_value(entry.entity, entry.slot)?;
            let reversed = same_value(&shown, &entry.seen)
                || self.later_of(&entry)?.iter().any(|e| same_value(&self.wanted(e), &shown));
            if reversed && !same_value(&shown, &self.wanted(&entry)) {
                self.push_if_there(&entry.edit, batch, now, None)?;
            }
        }
        Ok(())
    }

    /// Whether an edit that the user first made after this one is still in force. An older one that
    /// was made again meanwhile does not count.
    fn is_below_newer(&self, entry: &Entry) -> Result<bool> {
        let own = first_made(self.conn, entry)?;
        for later in self.later_of(entry)? {
            if first_made(self.conn, &later)? > own && self.in_force(&later)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The user's edits that a batch is about in the end: the ones that it brings back if it is an
    /// undo (`odd` is 1), or that it made again if it is a redo (0). The last one of each slot.
    fn edits_behind(&self, batch: i64, odd: i64) -> Result<Vec<Entry>> {
        let mut last: Vec<Entry> = Vec::new();
        for entry in self.all_behind(batch, odd)? {
            last.retain(|e| (e.entity, e.slot) != (entry.entity, entry.slot));
            last.push(entry);
        }
        Ok(last)
    }

    fn all_behind(&self, batch: i64, odd: i64) -> Result<Vec<Entry>> {
        // Every second batch on the way down from an undo holds edits that the user made.
        let made = entries(
            self.conn,
            "WHERE o.state NOT IN (8, 9) AND o.batch IN (
               WITH RECURSIVE down(id, depth) AS (
                 SELECT id, 1 FROM batch WHERE undone_by = ?1
                 UNION ALL SELECT b.id, depth + 1 FROM batch b JOIN down d ON b.undone_by = d.id)
               SELECT id FROM down
               WHERE depth % 2 = ?2 AND (SELECT max(depth) FROM down) % 2 = ?2)",
            [batch, odd],
        )?;
        Ok(made.into_iter().filter(|e| !e.creates()).collect())
    }

    /// The user's edit that this one reversed, unless it is one itself.
    fn origin(&self, entry: &Entry) -> Result<Option<Entry>> {
        let mut made = self.all_behind(entry.batch, 1)?;
        made.retain(|e| (e.entity, e.slot) == (entry.entity, entry.slot));
        // An edit that was made again can be there twice, below a later one and above it. The
        // reversal of each comes right after it.
        let order = self.in_order(entry)?;
        let before = order.iter().rev().skip_while(|e| e.id != entry.id);
        let nearest = before.map(|e| e.id).find(|id| made.iter().any(|e| e.id == *id));
        let last = made.last().map(|e| e.id);
        Ok(made.into_iter().find(|e| Some(e.id) == nearest.or(last)))
    }

    fn take_back(&mut self, entry: &Entry, batch: i64, now: Timestamp) -> Result<()> {
        self.check_vanishing(entry)?;
        match entry.state {
            IntentState::Canceled | IntentState::Discarded => Ok(()),
            IntentState::Queued | IntentState::Parked | IntentState::Failed => {
                if entry.creates() {
                    self.cancel_all(entry.entity, batch)
                } else {
                    self.cancel_or_reverse(entry, batch, now)
                }
            }
            IntentState::Void => match (&entry.edit, entry.replaced_by) {
                // It brought back what Wrike did not know. Put that away again.
                (Edit::RestoreTask(_) | Edit::RestoreFolder(_), Some(delete)) => {
                    match self.own_create(entry.entity)?.filter(|e| e.state.is_unsent()) {
                        Some(create) => {
                            self.swallow(create.entity, delete)?;
                            self.cancel(entry, batch).map(|_| ())
                        }
                        None => self.reverse(entry, batch, now),
                    }
                }
                _ => self.cancel_or_reverse(entry, batch, now),
            },
            IntentState::Replaced => {
                let mut carrier = self.carrier(entry)?;
                let direct = carrier.id;
                while carrier.state == IntentState::Replaced {
                    carrier = self.carrier(&carrier)?;
                }
                // An earlier request may have had this edit, and may still arrive.
                let was_sent = carrier.creates() && Some(entry.id.0) <= carrier.sent_upto;
                match carrier.state {
                    IntentState::Sending | IntentState::Uncertain | IntentState::Acknowledged => {
                        self.reverse(entry, batch, now)
                    }
                    IntentState::Queued | IntentState::Parked | IntentState::Failed if was_sent => {
                        self.reverse(entry, batch, now)
                    }
                    _ if entry.creates() => {
                        // It was deleted before it was sent. What was done to it goes as well.
                        for other in self.dependents(entry.entity, Some(direct))? {
                            self.bring_back(&other)?;
                        }
                        self.cancel_all(entry.entity, batch)
                    }
                    _ => {
                        // The edit that took over now also replaces what this one had replaced.
                        run(
                            self.conn,
                            "UPDATE outbox SET replaced_by = ?2 WHERE replaced_by = ?1",
                            [entry.id.0, direct.0],
                        )?;
                        let stays = self.hand_on(entry)?.is_some();
                        run(
                            self.conn,
                            "UPDATE outbox SET state = 8, canceled_by = ?2 WHERE seq = ?1",
                            [entry.id.0, batch],
                        )?;
                        self.touch(entry)?;
                        self.touch(&carrier)?;
                        if stays { Ok(()) } else { self.reverse_rest(entry, batch, now) }
                    }
                }
            }
            IntentState::Sending | IntentState::Uncertain | IntentState::Acknowledged => {
                self.reverse(entry, batch, now)
            }
        }
    }

    /// Takes back an edit that was not sent itself.
    fn cancel_or_reverse(&mut self, entry: &Entry, batch: i64, now: Timestamp) -> Result<()> {
        let stays = self.hand_on(entry)?.is_some();
        if self.cancel(entry, batch)? {
            self.settle()?;
            let shown = self.shown_value(entry.entity, entry.slot)?;
            return self.push_if_there(&inverse(entry)?, batch, now, Some(shown));
        }
        if stays { Ok(()) } else { self.reverse_rest(entry, batch, now) }
    }

    /// What a canceled edit wanted can still be there, if another edit did the same and was undone
    /// before.
    fn reverse_rest(&mut self, entry: &Entry, batch: i64, now: Timestamp) -> Result<()> {
        self.settle()?;
        if same_value(&self.shown_value(entry.entity, entry.slot)?, &self.wanted(entry)) {
            return self.reverse(entry, batch, now);
        }
        Ok(())
    }

    /// Takes out everything about a thing that was never sent.
    fn cancel_all(&mut self, entity: Entity, batch: i64) -> Result<()> {
        self.let_go(entity)?;
        // Taking out a move may bring back an earlier one, so look again each time.
        loop {
            let mut all = self.dependents(entity, None)?;
            // Tasks leave their old folder only because of the new one, which is found first.
            let leaves =
                |e: &Entry| matches!(e.edit, Edit::RemoveFolder(..) | Edit::RemoveParent(..));
            let at = all.iter().rposition(leaves).or(all.len().checked_sub(1));
            let Some(at) = at else { return Ok(()) };
            self.cancel(&all.swap_remove(at), batch)?;
        }
    }

    /// Takes an unsent edit out, and brings back what it had replaced. Returns true if that is an
    /// old reversal that no longer goes back far enough.
    fn cancel(&mut self, entry: &Entry, batch: i64) -> Result<bool> {
        let carried = self.carried(entry.id)?;
        run(
            self.conn,
            "UPDATE outbox SET state = 8, canceled_by = ?2 WHERE seq = ?1",
            [entry.id.0, batch],
        )?;
        self.touch(entry)?;
        if entry.creates() || self.never_came(entry.entity)? {
            for other in carried {
                // It traveled with the create, so it goes with it, also if that is gone already.
                self.cancel(&other, batch)?;
            }
            return Ok(false);
        }
        let next = self.hand_on(entry)?;
        let (mut same, others): (Vec<Entry>, Vec<Entry>) =
            carried.into_iter().partition(|e| e.entity == entry.entity && e.slot == entry.slot);
        for other in &others {
            self.bring_back(other)?;
        }
        if let Some(next) = next.as_ref().filter(|next| !next.state.needs_attention()) {
            // Sent or shown now, they would overwrite the later edit, which stays.
            let expected = entry.state.is_unsent().then_some(&entry.expected);
            self.put_below(&same, next, expected)?;
            return Ok(false);
        }
        if same.is_empty() {
            return Ok(false);
        }
        // Only one of them can show: the last one that was not undone, or else the reversal that
        // goes back as far as this edit does now.
        let mut top = same.iter().rposition(|e| same_value(&self.wanted(e), &entry.seen));
        for (at, other) in same.iter().enumerate() {
            if self.in_force(other)? {
                top = Some(at);
            }
        }
        let outdated = top.is_none() && next.is_none() && entry.slot != Slot::Place;
        let top = top.unwrap_or(same.len() - 1);
        let mut top = same.remove(top);
        for other in &same {
            self.replace(other, top.id)?;
        }
        if !entry.state.needs_attention() {
            top.expected = entry.expected.clone();
            self.set_expected(top.id, &top.expected)?;
        }
        let later = self.later_of(&top)?;
        if next.is_none() && !top.creates() && top.problem.is_none() {
            for stays in later.iter().rev() {
                if !stays.state.needs_attention() && self.in_force(stays)? {
                    self.put_below(std::slice::from_ref(&top), stays, Some(&top.expected))?;
                    return Ok(outdated);
                }
            }
        }
        self.insist(top.id)?;
        if next.is_some() || later.is_empty() || top.creates() || top.problem.is_some() {
            self.bring_back(&top)?;
        } else {
            self.bring_forward(&top)?;
        }
        Ok(outdated)
    }

    /// Puts edits that a canceled one had replaced below one that stays. That one may not have been
    /// needed because another one did the same. If that is over, `expected` is what it finds.
    fn put_below(
        &mut self,
        edits: &[Entry],
        stays: &Entry,
        expected: Option<&Value>,
    ) -> Result<()> {
        for edit in edits {
            self.replace(edit, stays.id)?;
        }
        let mut carrier = stays.clone();
        while carrier.state == IntentState::Replaced {
            carrier = self.carrier(&carrier)?;
        }
        if let Some(expected) = expected
            && carrier.state == IntentState::Void
            && carrier.replaced_by.is_none()
        {
            self.set_expected(carrier.id, expected)?;
            self.requeue_entry(&carrier)?;
        }
        Ok(())
    }

    /// Whether the edit that creates this thing was taken back before Wrike heard of it.
    fn never_came(&self, entity: Entity) -> Result<bool> {
        let (kind, lid) = entity.code();
        let known =
            format!("SELECT 1 FROM {} WHERE lid = ?1 AND remote_id IS NOT NULL", entity.table());
        if exists(self.conn, &known, [lid])? {
            return Ok(false);
        }
        let made = entries(
            self.conn,
            "WHERE o.entity_kind = ?1 AND o.entity = ?2 AND o.state NOT IN (8, 9)",
            (kind, lid),
        )?;
        Ok(!made.iter().any(Entry::creates))
    }

    /// Prepares taking an edit away from below the next one of its slot that stays: that one now
    /// builds on what this one was made on. Returns it, if there is one.
    fn hand_on(&mut self, entry: &Entry) -> Result<Option<Entry>> {
        for mut next in self.later_of(entry)? {
            if self.in_force(&next)? {
                // Otherwise someone else changed the value in between. Wrike decides on places,
                // so those never match.
                if entry.slot == Slot::Place || same_value(&next.seen, &self.wanted(entry)) {
                    next.seen = entry.seen.clone();
                    self.set_seen(next.id, &next.seen)?;
                }
                return Ok(Some(next));
            }
        }
        Ok(None)
    }

    fn set_seen(&self, id: EditId, seen: &Value) -> Result<()> {
        let seen = serde_json::to_string(seen)?;
        run(self.conn, "UPDATE outbox SET seen = ?2 WHERE seq = ?1", params![id.0, seen])?;
        Ok(())
    }

    pub(super) fn set_expected(&self, id: EditId, expected: &Value) -> Result<()> {
        let expected = serde_json::to_string(expected)?;
        run(self.conn, "UPDATE outbox SET expected = ?2 WHERE seq = ?1", params![id.0, expected])?;
        Ok(())
    }

    /// All edits of the same slot, also the ones that are gone.
    fn in_order(&self, entry: &Entry) -> Result<Vec<Entry>> {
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

    /// Notes that an edit counts again because of what the user has done now. Other moves of this
    /// action must not push the task away from the dates that come back with it.
    pub(super) fn insist(&self, id: EditId) -> Result<()> {
        let sql = "UPDATE outbox SET insisted = (SELECT max(id) FROM batch) WHERE seq = ?1";
        run(self.conn, sql, [id.0]).map(|_| ())
    }

    /// Makes an edit again, after the later ones of its slot that were undone.
    fn bring_forward(&mut self, entry: &Entry) -> Result<()> {
        self.settle()?;
        let shown = self.shown_value(entry.entity, entry.slot)?;
        let new = match self.insert(&entry.edit, entry.batch, entry.created, None, Some(shown)) {
            // The task is gone, so its order does not matter.
            Err(StoreError::NotFound) => return self.bring_back(entry),
            other => other?,
        };
        self.set_seen(new.id, &entry.seen)?;
        self.insist(new.id)?;
        run(
            self.conn,
            "UPDATE outbox SET replaced_by = ?2 WHERE replaced_by = ?1",
            [entry.id.0, new.id.0],
        )?;
        self.move_to(entry, IntentState::Canceled)?;
        self.combine(&crate::intent::entry(self.conn, new.id)?)
    }

    fn reverse(&mut self, entry: &Entry, batch: i64, now: Timestamp) -> Result<()> {
        self.settle()?;
        if same_value(&entry.seen, &self.wanted(entry)) {
            // What it was made on top of was undone already.
            return Ok(());
        }
        match self.reverse_below(entry, batch, now) {
            Ok(false) => {}
            // What it changed is gone, so there is nothing left to reverse.
            Ok(true) | Err(StoreError::NotFound) => return Ok(()),
            Err(other) => return Err(other),
        }
        let mut entry = entry.clone();
        if let Value::Place { rank, next: Some((anchor, _)) } = &entry.seen
            && record::record(self.conn, anchor.0)?.is_none()
        {
            // The neighbor is gone, but others are still where it was.
            let Entity::Task(task) = entry.entity else { return Ok(()) };
            let Some(next) = self.neighbor(task, rank)? else { return Ok(()) };
            entry.seen = Value::Place { rank: rank.clone(), next: Some(next) };
        }
        let entry = &entry;
        let edit = inverse(entry)?;
        let expected = match self.wanted(entry) {
            // Restoring a deleted task expects it to be deleted, and so on.
            wanted @ Value::Exists(_) => wanted,
            Value::Place { .. } => self.shown_value(entry.entity, entry.slot)?,
            wanted => wanted,
        };
        self.push_if_there(&edit, batch, now, Some(expected))
    }

    /// Reverses a sent edit without touching a later one of the same slot, which stays. Undoing
    /// that one as well then goes back to before both. Returns false if there is no later one.
    fn reverse_below(&mut self, entry: &Entry, batch: i64, now: Timestamp) -> Result<bool> {
        if entry.creates() {
            return Ok(false);
        }
        let Some(next) = self.hand_on(entry)? else { return Ok(false) };
        if next.seen != entry.seen {
            return Ok(true);
        }
        let wanted = self.wanted(entry);
        // If the later edit is taken back before it is sent, the reversal has to come forward.
        // If not, it is still what a redo looks for.
        let below = self.insert(&inverse(entry)?, batch, now, None, Some(wanted.clone()))?;
        self.set_seen(below.id, &wanted)?;
        run(
            self.conn,
            "UPDATE outbox SET replaced_by = ?2
             WHERE replaced_by = ?1 AND batch = ?3 AND slot = ?4 AND state = 6",
            params![next.id.0, below.id.0, batch, entry.slot.key()],
        )?;
        self.replace(&below, next.id)?;
        Ok(true)
    }
}
