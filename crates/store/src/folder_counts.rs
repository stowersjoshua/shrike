//! How much is left to do in each folder.

use model::{FolderCounts, FolderId, StatusGroup};

use crate::error::Result;
use crate::record::{column, group_code, value};
use crate::view::View;

/// Where a folder is in a list with room for all of them.
fn place(folder: i64) -> usize {
    usize::try_from(folder).unwrap_or(usize::MAX)
}

impl View<'_> {
    /// Open tasks in each folder and those below it, each task once.
    ///
    /// SQLite alone would have to sort every pair of a task and a folder above it to count tasks
    /// only once, which takes ten times as long.
    pub fn folder_counts(&self) -> Result<FolderCounts> {
        // Folders are numbered from 1 without large gaps, so their numbers can be places in lists.
        let size: Option<i64> =
            value(self.conn, "SELECT coalesce(max(lid), 0) + 1 FROM folder", [])?;
        let mut above: Vec<Vec<usize>> = vec![Vec::new(); size.map_or(0, place)];
        let closure = "SELECT ancestor, descendant FROM folder_closure";
        let mut closure = self.conn.prepare_cached(closure)?;
        let mut rows = closure.query([])?;
        while let Some(row) = rows.next()? {
            if let Some(above) = above.get_mut(place(row.get(1)?)) {
                above.push(place(row.get(0)?));
            }
        }
        let open = [StatusGroup::Active, StatusGroup::Deferred].map(group_code);
        let sql = "SELECT t.lid FROM status s JOIN task t ON t.status = s.lid
                   WHERE s.grp IN (?1, ?2)";
        let mut open: Vec<i64> = column(self.conn, sql, open)?;
        open.sort_unstable();

        let mut open = open.into_iter().peekable();
        // For each folder also the last task that was counted, because a task can be in several
        // folders below the same one.
        let mut counts = vec![(0_u32, 0_i64); above.len()];
        let homes = "SELECT task, folder FROM task_home ORDER BY task";
        let mut homes = self.conn.prepare_cached(homes)?;
        let mut rows = homes.query([])?;
        while let Some(row) = rows.next()? {
            let task: i64 = row.get(0)?;
            while open.next_if(|next| *next < task).is_some() {}
            if open.peek() != Some(&task) {
                continue;
            }
            for folder in above.get(place(row.get(1)?)).into_iter().flatten() {
                if let Some((count, last)) = counts.get_mut(*folder)
                    && std::mem::replace(last, task) != task
                {
                    *count += 1;
                }
            }
        }
        let counted = (0..).zip(counts).filter(|(_, (count, _))| *count > 0);
        Ok(counted.map(|(folder, (count, _))| (FolderId(folder), count)).collect())
    }
}
