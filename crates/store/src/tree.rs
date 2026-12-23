//! Where folders are, for the user: what Wrike told, with the user's own edits on top.

use std::collections::{HashMap, HashSet};

use model::{Catalog, Edit, TaskId, replay};
use rusqlite::Connection;

use crate::error::Result;
use crate::intent::{Entry, entries, folded};
use crate::project::PRESENT;
use crate::record::{collect, column, exists, value};
use crate::view::root_folder;

/// The edits of folders that are not settled and that views show, oldest first.
fn waiting(conn: &Connection) -> Result<Vec<Entry>> {
    let mut found = entries(conn, "WHERE o.entity_kind = 4 AND o.state <= 4", [])?;
    found.retain(Entry::shows);
    Ok(found)
}

/// Folders that are deleted in Wrike and that the user brings back.
pub(crate) fn brought_back(conn: &Connection) -> Result<HashSet<i64>> {
    let restores = |entry: &Entry| matches!(entry.edit, Edit::RestoreFolder(_));
    Ok(waiting(conn)?.iter().filter(|e| restores(e)).map(|e| e.entity.code().1).collect())
}

/// Replays the user's edits on the folders that Wrike has.
pub(crate) fn lay_edits_on(conn: &Connection, catalog: &mut Catalog) -> Result<()> {
    let all = waiting(conn)?;
    for (at, entry) in all.iter().enumerate() {
        // While a deletion is on its way, the user can want the folder back already.
        let is_restored = || {
            let mut later = all[at..].iter().filter(|later| later.entity == entry.entity);
            later.any(|later| matches!(later.edit, Edit::RestoreFolder(_)))
        };
        match folded(conn, entry)? {
            Edit::CreateFolder(new) => {
                let id = model::FolderId(entry.entity.code().1);
                if !catalog.folders.contains_key(&id) {
                    catalog.put_folder(replay::create_folder(id, &new));
                }
            }
            Edit::RenameFolder(id, title) => _ = catalog.rename_folder(id, &title),
            Edit::DeleteFolder(id) if !is_restored() => _ = catalog.remove_folder(id),
            // Restored ones are loaded like the folders that Wrike has.
            _ => {}
        }
    }
    Ok(())
}

/// Every pair of a folder and one below it that the last write has left behind.
pub(crate) fn stored_closure(conn: &Connection) -> Result<HashSet<(i64, i64)>> {
    let sql = "SELECT ancestor, descendant FROM folder_closure";
    let pairs = collect(conn, sql, [], |row| Ok((row.get(0)?, row.get(1)?)))?;
    Ok(pairs.into_iter().collect())
}

/// Every pair of a folder and one below it, the folder itself included. A deleted folder is below
/// none, but one that the user is about to delete still is: until Wrike has done it, somebody can
/// put something into it, and that must not disappear from the folders above.
pub(crate) fn closure(conn: &Connection) -> Result<HashSet<(i64, i64)>> {
    let mut parents: HashMap<i64, Vec<i64>> = HashMap::new();
    let deleted = "SELECT lid FROM folder WHERE state IN (2, 3)";
    let mut deleted: HashSet<i64> = column(conn, deleted, [])?.into_iter().collect();
    for back in brought_back(conn)? {
        deleted.remove(&back);
    }
    let edges = collect(conn, "SELECT child, parent FROM folder_edge", [], |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
    })?;
    for (child, parent) in edges {
        if !deleted.contains(&child) && !deleted.contains(&parent) {
            parents.entry(child).or_default().push(parent);
        }
    }
    for entry in waiting(conn)? {
        let lid = entry.entity.code().1;
        let state: Option<i64> = value(conn, "SELECT state FROM folder WHERE lid = ?1", [lid])?;
        if let (Edit::CreateFolder(new), true) = (&entry.edit, state != Some(PRESENT)) {
            parents.entry(lid).or_default().push(new.parent.0);
        }
    }
    let mut out = HashSet::new();
    for folder in column::<i64>(conn, "SELECT lid FROM folder", [])? {
        let mut open = vec![folder];
        out.insert((folder, folder));
        while let Some(id) = open.pop() {
            let above = parents.get(&id).into_iter().flatten().copied();
            open.extend(above.filter(|parent| out.insert((*parent, folder))));
        }
    }
    Ok(out)
}

/// Whether a task has been deleted before, so that it holds no subtask any more.
const IS_AWAY: &str = "SELECT 1 FROM task_base t WHERE t.remote_id = ?1 AND (t.state IN (2, 3) OR (
    SELECT o.edit ->> '$.DeleteTask' FROM outbox o
    WHERE o.entity_kind = 0 AND o.entity = t.lid AND o.slot = 'exists' AND o.state IN (1, 2)
    ORDER BY o.seq DESC LIMIT 1) IS NOT NULL)";

/// A task, and all that Wrike deletes along with it: the subtasks that are in no folder and below no
/// task that stays, and what is below those in the same way.
pub(crate) fn goes_along(conn: &Connection, task: TaskId) -> Result<Vec<TaskId>> {
    let ids = |text: Option<String>| -> Result<Vec<String>> {
        Ok(text.map(|text| serde_json::from_str(&text)).transpose()?.unwrap_or_default())
    };
    let mut found = vec![task];
    let remote = "SELECT remote_id FROM task_base WHERE lid = ?1 AND remote_id IS NOT NULL";
    let mut names = column::<String>(conn, remote, [task.0])?;
    let mut root = None;
    let mut next = 0;
    while let Some(parent) = names.get(next) {
        let sql = "SELECT t.lid, t.remote_id, t.json ->> '$.parentIds', t.json ->> '$.superTaskIds'
                   FROM subtask s JOIN task_base t ON t.lid = s.child
                   WHERE s.parent = ?1 AND t.json IS NOT NULL AND t.remote_id IS NOT NULL";
        let below = collect(conn, sql, [parent], |row| {
            Ok((TaskId(row.get(0)?), row.get::<_, String>(1)?, row.get(2)?, row.get(3)?))
        })?;
        for (task, name, folders, parents) in below {
            if root.is_none() {
                root = Some(root_folder(conn)?);
            }
            // The root of the account is no place of its own.
            let is_root =
                |folder: &String| root.as_ref().is_some_and(|r| r.as_ref() == Some(folder));
            let mut stays = !ids(folders)?.iter().all(is_root);
            for parent in ids(parents)?.iter().filter(|parent| !names.contains(parent)) {
                stays = stays || !exists(conn, IS_AWAY, [parent])?;
            }
            if !stays && !found.contains(&task) {
                found.push(task);
                names.push(name);
            }
        }
        next += 1;
    }
    Ok(found)
}
