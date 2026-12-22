//! Taking in folders: from lists, and from the answers to our own edits.

use std::collections::{HashMap, HashSet};

use api::{Id, wire};
use model::{Edit, FolderId, TaskId};
use rusqlite::{OptionalExtension, params};

use crate::apply::{Applied, RequestNo, marked, mismatch};
use crate::error::{Result, StoreError};
use crate::intent::{Entity, Entry, IntentState, unsettled_of};
use crate::project::{GONE, IN_BIN, PRESENT, UNKNOWN};
use crate::record::{collect, column, exists, run, value};
use crate::tx::{Known, Tx};
use crate::wire as convert;

/// Places folders that only their own parent list mentions after the ordered ones.
const LAST: i64 = 1_000_000;

struct FolderRow {
    state: i64,
    updated: Option<i64>,
    fetched_no: i64,
    acked_no: i64,
    json: Option<String>,
}

impl Tx<'_> {
    /// Takes in folders and projects. With `complete`, folders that are not listed are gone.
    /// `asked` is the number of the request.
    ///
    /// Returns the folders whose row cannot be used, because the request left before our latest
    /// write to them. They have to be read again.
    pub fn apply_folders(
        &mut self,
        folders: &[wire::Folder],
        complete: bool,
        asked: RequestNo,
    ) -> Result<Vec<Id>> {
        let rows: Vec<_> = folders.iter().map(|folder| (folder, asked)).collect();
        self.apply_folder_rows(&rows, complete.then_some(asked))
    }

    /// The same for rows that come from several requests. With `complete`, which is the number of
    /// the first request for a full list, folders that are not listed are gone.
    pub fn apply_folder_rows(
        &mut self,
        rows: &[(&wire::Folder, RequestNo)],
        complete: Option<RequestNo>,
    ) -> Result<Vec<Id>> {
        self.step(|tx| {
            let mut listed = HashSet::new();
            let (mut stored, mut again, mut arrived) = (Vec::new(), Vec::new(), Vec::new());
            let real = |f: &wire::Folder| {
                !matches!(f.scope, Some(wire::ItemScope::WsRoot | wire::ItemScope::RbRoot))
            };
            for &(folder, asked) in rows.iter().filter(|(folder, _)| real(folder)) {
                let (lid, created) = tx.find_folder(folder)?;
                listed.insert(lid);
                arrived.extend(created);
                match tx.store_folder(lid, folder, asked, None)? {
                    Applied::Stored => stored.push(folder),
                    Applied::Refetch => again.push(folder.id.clone()),
                    Applied::Older => {}
                }
            }
            tx.apply_edges(&stored)?;
            for entry in arrived {
                tx.keep_parent(&entry)?;
                tx.settle_acknowledged(&entry)?;
            }
            if let Some(first) = complete {
                let here = "SELECT lid FROM folder WHERE state = 1 AND remote_id IS NOT NULL
                              AND max(fetched_no, acked_no) < ?1";
                for lid in column::<i64>(tx.conn, here, [first.number()])? {
                    if !listed.contains(&lid) {
                        tx.set_folder_state(lid, GONE)?;
                    }
                }
            }
            tx.touch_without_status()?;
            Ok(again)
        })
    }

    /// Wrike does not know this folder any more, not even in the recycle bin.
    pub fn folder_gone(&mut self, folder: FolderId, asked: RequestNo) -> Result<()> {
        self.step(|tx| {
            let sql = "SELECT 1 FROM folder WHERE lid = ?1 AND max(fetched_no, acked_no) < ?2";
            if exists(tx.conn, sql, [folder.0, asked.number()])? {
                tx.set_folder_state(folder.0, GONE)?;
            }
            Ok(())
        })
    }

    /// The local id of a folder from an answer. Recognizes one that we created ourselves but whose
    /// answer was lost, as [`Tx::apply_task`] does with tasks.
    fn find_folder(&mut self, folder: &wire::Folder) -> Result<(i64, Option<Entry>)> {
        if let Some(entry) = marked(self.conn, Entity::Folder(FolderId(0)), &folder.metadata)? {
            self.bind(entry.entity, &folder.id)?;
            return Ok((entry.entity.code().1, Some(entry)));
        }
        Ok((self.lid(Known::Folder, &folder.id)?, None))
    }

    fn folder_row(&self, lid: i64) -> Result<FolderRow> {
        self.conn
            .prepare_cached(
                "SELECT state, updated, fetched_no, acked_no, json FROM folder WHERE lid = ?1",
            )?
            .query_row([lid], |row| {
                Ok(FolderRow {
                    state: row.get(0)?,
                    updated: row.get(1)?,
                    fetched_no: row.get(2)?,
                    acked_no: row.get(3)?,
                    json: row.get(4)?,
                })
            })
            .optional()?
            .ok_or(StoreError::NotFound)
    }

    /// The same rules as for tasks: the time that Wrike gives decides first, then the order of the
    /// requests. `confirms` is the request with our own write, if this is the answer to it.
    fn store_folder(
        &mut self,
        lid: i64,
        folder: &wire::Folder,
        asked: RequestNo,
        confirms: Option<RequestNo>,
    ) -> Result<Applied> {
        let old = self.folder_row(lid)?;
        let told = folder.updated_date.map(|t| t.as_second());
        let number = asked.number();
        // While our own write is being confirmed, everything asked before now is out of date.
        let now = RequestNo(self.requests).number();
        if let Some(write) = confirms {
            if told.is_some() && (told, write.number()) < (old.updated, old.fetched_no) {
                // A list that left after our write was faster and shows what happened since.
                run(self.conn, "UPDATE folder SET acked_no = ?2 WHERE lid = ?1", [lid, now])?;
                return Ok(Applied::Older);
            }
        } else if number <= old.acked_no {
            let is_older = told < old.updated;
            return Ok(if is_older { Applied::Older } else { Applied::Refetch });
        } else if old.state != UNKNOWN
            && (told.or(old.updated), number) <= (old.updated, old.fetched_no)
        {
            return Ok(Applied::Older);
        }
        let is_deleted = folder.scope.as_ref().is_some_and(wire::ItemScope::is_deleted);
        let state = if is_deleted { IN_BIN } else { PRESENT };
        let json = convert::merge_folder(old.json.as_deref(), folder)?;
        let (fetched, acked) = match confirms {
            Some(_) => (now, now),
            None => (number, old.acked_no),
        };
        run(
            self.conn,
            "UPDATE folder SET state = ?2, updated = ?3, fetched_no = ?4, acked_no = ?5, json = ?6
             WHERE lid = ?1",
            params![lid, state, told.or(old.updated), fetched, acked, json],
        )?;
        if old.state != state {
            self.work.tree = true;
            self.catalog_changed()?;
        } else if state == PRESENT && old.json.as_deref() != Some(&json) {
            self.catalog_changed()?;
        }
        Ok(Applied::Stored)
    }

    fn set_folder_state(&mut self, lid: i64, state: i64) -> Result<()> {
        run(self.conn, "UPDATE folder SET state = ?2 WHERE lid = ?1", [lid, state])?;
        self.work.tree = true;
        self.catalog_changed()
    }

    /// Takes in Wrike's answer to a write of ours.
    pub(crate) fn confirm_folder(
        &mut self,
        entry: &Entry,
        folder: &wire::Folder,
        asked: Option<RequestNo>,
    ) -> Result<Applied> {
        let Entity::Folder(lid) = entry.entity else { return Err(mismatch(entry)) };
        let now = RequestNo(self.requests);
        let bound = "SELECT 1 FROM folder WHERE lid = ?1 AND remote_id != ?2";
        if exists(self.conn, bound, params![lid.0, folder.id.as_str()])? {
            if !entry.creates() {
                return Err(mismatch(entry));
            }
            // Two requests for one create arrived. We already work with the other folder.
            let twin = self.lid(Known::Folder, &folder.id)?;
            let applied = self.store_folder(twin, folder, now, None)?;
            self.apply_edges(&[folder])?;
            return Ok(applied);
        }
        self.bind(entry.entity, &folder.id)?;
        let mut told = folder.clone();
        if matches!(entry.edit, Edit::DeleteFolder(_)) && told.scope.is_none() {
            told.scope = Some(wire::ItemScope::RbFolder);
        }
        let applied = self.store_folder(lid.0, &told, now, Some(asked.unwrap_or(now)))?;
        if applied == Applied::Stored {
            self.apply_edges(&[&told])?;
        }
        self.keep_parent(entry)?;
        Ok(applied)
    }

    /// A folder that we made is where we made it, also if the answer does not say so.
    fn keep_parent(&mut self, entry: &Entry) -> Result<()> {
        let known = "SELECT 1 FROM folder_edge WHERE child = ?1";
        if let (Edit::CreateFolder(new), (_, lid)) = (&entry.edit, entry.entity.code())
            && !exists(self.conn, known, [lid])?
        {
            self.join(new.parent.0, lid, LAST)?;
            self.work.tree = true;
        }
        Ok(())
    }

    /// Gives `to` everything that Wrike told about `from`, which is the same folder.
    pub(crate) fn absorb_folder(&mut self, from: i64, to: i64) -> Result<()> {
        let conn = self.conn;
        // They name the folder by Wrike's id, which means the other one from now on.
        let inside = "SELECT task FROM task_home WHERE folder = ?1";
        self.work.tasks.extend(column::<i64>(conn, inside, [from])?);
        let columns = "state, updated, fetched_no, acked_no, json";
        let sql = format!(
            "UPDATE folder SET ({columns}) =
               (SELECT {columns} FROM folder WHERE lid = ?1) WHERE lid = ?2"
        );
        run(conn, &sql, [from, to])?;
        run(conn, "UPDATE folder SET state = 3, json = NULL WHERE lid = ?1", [from])?;
        for end in ["parent", "child"] {
            let sql = format!("UPDATE OR REPLACE folder_edge SET {end} = ?2 WHERE {end} = ?1");
            run(conn, &sql, [from, to])?;
        }
        let slot = |lid| crate::intent::Slot::Folder(FolderId(lid)).key();
        run(
            conn,
            "UPDATE outbox SET slot = ?2 WHERE entity_kind = 0 AND slot = ?1",
            [slot(from), slot(to)],
        )?;
        self.work.tree = true;
        self.catalog_changed()
    }

    /// A folder's own list of parents decides where it is. The parent's list of children gives
    /// the order, and decides only for children that did not tell their parents.
    fn apply_edges(&mut self, folders: &[&wire::Folder]) -> Result<()> {
        let mut told = HashSet::new();
        let mut changed = false;
        let live = |f: &&&wire::Folder| !f.scope.as_ref().is_some_and(wire::ItemScope::is_deleted);
        for folder in folders.iter().filter(live) {
            let Some(parents) = &folder.parent_ids else { continue };
            let child = self.lid(Known::Folder, &folder.id)?;
            told.insert(child);
            let new = self.lids(Known::Folder, parents)?;
            let old = column::<i64>(
                self.conn,
                "SELECT parent FROM folder_edge WHERE child = ?1",
                [child],
            )?;
            for parent in old.iter().filter(|p| !new.contains(p)) {
                self.cut(*parent, child)?;
                changed = true;
            }
            for parent in new.iter().filter(|p| !old.contains(p)) {
                self.join(*parent, child, LAST)?;
                changed = true;
            }
        }
        for folder in folders.iter().filter(live) {
            let Some(children) = &folder.child_ids else { continue };
            let parent = self.lid(Known::Folder, &folder.id)?;
            let new = self.lids(Known::Folder, children)?;
            // Of a folder that we have changed ourselves, a list of its parent can be out of date
            // for a while. And one that is deleted keeps its place for the case that it returns.
            let old: HashMap<i64, (i64, bool)> = collect(
                self.conn,
                "SELECT e.child, e.pos, f.state NOT IN (2, 3) AND f.acked_no = 0
                 FROM folder_edge e JOIN folder f ON f.lid = e.child WHERE e.parent = ?1",
                [parent],
                |row| Ok((row.get(0)?, (row.get(1)?, row.get(2)?))),
            )?
            .into_iter()
            .collect();
            for (child, pos) in new.iter().zip(0..) {
                let is_known = old.contains_key(child);
                let is_there = old.get(child).is_some_and(|(at, _)| *at == pos);
                if !is_there && (is_known || !told.contains(child)) {
                    self.join(parent, *child, pos)?;
                    changed = true;
                }
            }
            for (child, (_, can_go)) in &old {
                if *can_go && !new.contains(child) && !told.contains(child) {
                    self.cut(parent, *child)?;
                    changed = true;
                }
            }
        }
        if changed {
            self.work.tree = true;
            self.catalog_changed()?;
        }
        Ok(())
    }

    fn cut(&self, parent: i64, child: i64) -> Result<()> {
        run(
            self.conn,
            "DELETE FROM folder_edge WHERE parent = ?1 AND child = ?2",
            [parent, child],
        )?;
        Ok(())
    }

    fn join(&self, parent: i64, child: i64, pos: i64) -> Result<()> {
        run(
            self.conn,
            "INSERT INTO folder_edge VALUES (?1, ?2, ?3)
             ON CONFLICT(parent, child) DO UPDATE SET pos = ?3",
            [parent, child, pos],
        )?;
        Ok(())
    }

    /// How many tasks are directly in a folder, as the user sees it.
    pub(crate) fn tasks_in(&self, folder: FolderId) -> Result<usize> {
        let sql = "SELECT t.folders FROM task_home h JOIN task t ON t.lid = h.task
                   WHERE h.folder = ?1";
        let mut count = 0;
        for folders in column::<String>(self.conn, sql, [folder.0])? {
            count +=
                usize::from(crate::record::ids_from_text(&folders, FolderId)?.contains(&folder));
        }
        Ok(count)
    }

    /// Whether a folder was there and is not any more, as the user sees it. One that Wrike only
    /// names, because the user may not see it, is not deleted.
    pub(crate) fn is_folder_deleted(&self, folder: FolderId) -> Result<bool> {
        if self.catalog()?.folders.contains_key(&folder) {
            return Ok(false);
        }
        let named = "SELECT 1 FROM folder WHERE lid = ?1 AND state = 0 AND remote_id IS NOT NULL";
        Ok(!exists(self.conn, named, [folder.0])?)
    }

    /// The title of a folder, also of one that was deleted.
    pub(crate) fn folder_title(&self, folder: FolderId) -> Result<String> {
        if let Some(folder) = self.catalog()?.folders.get(&folder) {
            return Ok(folder.title.clone());
        }
        let sql = "SELECT json ->> 'title' FROM folder WHERE lid = ?1";
        if let Some(title) = value::<Option<String>>(self.conn, sql, [folder.0])?.flatten() {
            return Ok(title);
        }
        let create = self.last_create(Entity::Folder(folder))?;
        Ok(match create.map(|create| create.edit) {
            Some(Edit::CreateFolder(new)) => new.title.trim().to_owned(),
            _ => String::new(),
        })
    }

    /// Refuses what would leave a task or a folder in places that are all deleted, so that nobody
    /// could find it.
    pub(crate) fn check_task_place(&mut self, task: TaskId) -> Result<()> {
        self.settle()?;
        let shown = crate::record::task(self.conn, task.0)?;
        for entry in unsettled_of(self.conn, Entity::Task(task))? {
            let Edit::AddFolder(_, folder) = entry.edit else { continue };
            if entry.state != IntentState::Queued || !self.is_folder_deleted(folder)? {
                continue;
            }
            // Not even a deleted task may wait for a folder that Wrike will never have.
            let named = "SELECT 1 FROM folder WHERE lid = ?1 AND remote_id IS NOT NULL";
            let create = self.own_create(Entity::Folder(folder))?;
            let will_be = exists(self.conn, named, [folder.0])?
                || create.is_some_and(|create| create.state != IntentState::Replaced);
            if shown.is_some() || !will_be {
                let base = self.base_record(task.0)?.map(|(record, _)| record.task);
                let title = shown.or(base).map(|task| task.title);
                return Err(nowhere(&title.unwrap_or_default()));
            }
        }
        let Some(found) = shown else { return Ok(()) };
        for folder in &found.folders {
            // The user is about to delete it, but only without anything in it.
            let going = unsettled_of(self.conn, Entity::Folder(*folder))?;
            let is_going = |e: &Entry| e.shows() && matches!(e.edit, Edit::DeleteFolder(_));
            if going.iter().any(is_going) && self.is_folder_deleted(*folder)? {
                return Err(nowhere(&found.title));
            }
        }
        if found.folders.is_empty() || !found.parents.is_empty() {
            return Ok(());
        }
        for folder in &found.folders {
            if !self.is_folder_deleted(*folder)? {
                return Ok(());
            }
        }
        Err(nowhere(&found.title))
    }
}

/// The same words as [`model::replay`] uses in the demo.
pub(crate) fn nowhere(title: &str) -> StoreError {
    StoreError::Invalid(format!("The folder that “{title}” was in was deleted."))
}
