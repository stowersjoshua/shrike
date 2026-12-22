//! One write: from the first change to the recomputed rows and the list of what changed.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use api::Id;
use model::{Attachment, Catalog, Changes, Comment, Link, StatusGroup, Task, TaskId};
use rusqlite::{Connection, params};

use crate::error::{Result, StoreError};
use crate::ledger::Ledger;
use crate::record::{Record, column, exists, group_code, run, value};
use crate::view::{CatalogCache, View};

/// What a write changed. Publish it after the write returned.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChangeSet {
    pub tasks: Changes,
    /// The reference data changed.
    pub catalog: bool,
    /// The new number of edits that wait for the user, if it changed.
    pub attention: Option<usize>,
    /// The new number of edits that Wrike has not confirmed, if it changed.
    pub pending: Option<usize>,
}

impl ChangeSet {
    pub fn is_empty(&self) -> bool {
        self.tasks.tasks.is_empty()
            && !self.tasks.reset
            && !self.catalog
            && self.attention.is_none()
            && self.pending.is_none()
    }
}

/// The tables whose rows stand for an id of Wrike's.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Known {
    Folder,
    Contact,
    Workflow,
    Field,
    ItemType,
    Task,
}

impl Known {
    fn table(self) -> &'static str {
        match self {
            Self::Folder => "folder",
            Self::Contact => "contact",
            Self::Workflow => "workflow",
            Self::Field => "field",
            Self::ItemType => "item_type",
            Self::Task => "task_base",
        }
    }
}

/// State that outlives one write. Dropped when a write fails, because it may name rows that were
/// rolled back.
#[derive(Debug, Default)]
pub(crate) struct Cache {
    pub ids: [HashMap<String, i64>; 6],
    pub statuses: HashMap<String, i64>,
    pub catalog: CatalogCache,
}

impl Cache {
    pub fn forget(&mut self) {
        *self = Self::default();
    }
}

/// The state before the write and now.
type Pair<T> = (Option<T>, Option<T>);

#[derive(Debug, Default)]
pub(crate) struct Work {
    pub tasks: BTreeSet<i64>,
    pub links: BTreeSet<i64>,
    pub comments: BTreeSet<i64>,
    pub attachments: BTreeSet<i64>,
    /// Tasks whose folders may have changed, for themselves and for their subtasks.
    pub homes: BTreeSet<i64>,
    pub tree: bool,

    pub task_pairs: BTreeMap<i64, Pair<Record>>,
    pub link_pairs: BTreeMap<i64, Pair<Link>>,
    pub comment_pairs: BTreeMap<i64, Pair<(TaskId, Comment)>>,
    pub attachment_pairs: BTreeMap<i64, Pair<(TaskId, Attachment)>>,
    pub home_pairs: BTreeMap<i64, (BTreeSet<i64>, BTreeSet<i64>)>,
    /// Approvals and "never loaded" are too rare to follow in detail: old and new text form.
    pub other_pairs: BTreeMap<i64, (String, String)>,
    /// The folder closure before the write, if the write changed it.
    pub old_closure: Option<HashSet<(i64, i64)>>,
    pub catalog: bool,
    pub reset: bool,
    /// What may be news: task, comment or 0, and when it happened if that has to be looked at.
    pub news: BTreeMap<(i64, i64), Option<i64>>,
}

/// Notes a new state and keeps the one from before the write.
pub(crate) fn note<T>(pairs: &mut BTreeMap<i64, Pair<T>>, id: i64, old: Option<T>, new: Option<T>) {
    pairs.entry(id).or_insert((old, None)).1 = new;
}

/// An open write. Everything done through it becomes visible at once, or not at all.
#[derive(Debug)]
pub struct Tx<'a> {
    pub(crate) conn: &'a Connection,
    pub(crate) cache: &'a mut Cache,
    pub(crate) requests: u64,
    pub(crate) work: Work,
    pub(crate) poisoned: bool,
}

impl<'a> Tx<'a> {
    pub(crate) fn new(conn: &'a Connection, cache: &'a mut Cache, requests: u64) -> Self {
        Self { conn, cache, requests, work: Work::default(), poisoned: false }
    }

    /// Reads the state as this write has left it so far.
    pub fn view(&mut self) -> Result<View<'_>> {
        self.settle()?;
        Ok(View { conn: self.conn, catalog: &self.cache.catalog })
    }

    pub(crate) fn catalog(&self) -> Result<Arc<Catalog>> {
        self.cache.catalog.get(self.conn)
    }

    /// Runs a step that must not be kept halfway, even if the caller ignores its error.
    pub(crate) fn step<R>(&mut self, f: impl FnOnce(&mut Self) -> Result<R>) -> Result<R> {
        if self.poisoned {
            return Err(StoreError::Poisoned);
        }
        let result = f(self);
        self.poisoned = result.is_err();
        result
    }

    /// The local id for one of Wrike's. An id that is new gets a row without content.
    pub(crate) fn lid(&mut self, table: Known, remote: &Id) -> Result<i64> {
        let remote = remote.as_str();
        if let Some(id) = self.cache.ids[table as usize].get(remote) {
            return Ok(*id);
        }
        let name = table.table();
        let find = format!("SELECT lid FROM {name} WHERE remote_id = ?1");
        let id = match value(self.conn, &find, [remote])? {
            Some(id) => id,
            None => {
                run(self.conn, &format!("INSERT INTO {name}(remote_id) VALUES (?1)"), [remote])?;
                let id = self.conn.last_insert_rowid();
                if matches!(table, Known::Folder) {
                    run(self.conn, "INSERT INTO folder_closure VALUES (?1, ?1)", [id])?;
                }
                id
            }
        };
        self.cache.ids[table as usize].insert(remote.to_owned(), id);
        Ok(id)
    }

    pub(crate) fn lids(&mut self, table: Known, remote: &[Id]) -> Result<Vec<i64>> {
        let mut out = Vec::with_capacity(remote.len());
        for id in remote {
            let id = self.lid(table, id)?;
            if !out.contains(&id) {
                out.push(id);
            }
        }
        Ok(out)
    }

    /// Tasks can name statuses that no workflow list contains, or only a group. Those get a
    /// stand-in, so that they still count as active or completed.
    pub(crate) fn status_lid(&mut self, remote: Option<&Id>, group: StatusGroup) -> Result<i64> {
        let stand_in;
        let remote = match remote {
            Some(remote) => remote.as_str(),
            None => {
                stand_in = format!("group:{group:?}");
                &stand_in
            }
        };
        if let Some(id) = self.cache.statuses.get(remote) {
            return Ok(*id);
        }
        let id = match value(self.conn, "SELECT lid FROM status WHERE remote_id = ?1", [remote])? {
            Some(id) => id,
            None => {
                run(
                    self.conn,
                    "INSERT INTO status(remote_id, grp) VALUES (?1, ?2)",
                    params![remote, group_code(group)],
                )?;
                let id = self.conn.last_insert_rowid();
                self.catalog_changed()?;
                id
            }
        };
        self.cache.statuses.insert(remote.to_owned(), id);
        Ok(id)
    }

    pub(crate) fn catalog_changed(&mut self) -> Result<()> {
        self.work.catalog = true;
        crate::view::bump(self.conn, "catalog_generation")
    }

    /// Brings the folder closure up to date, and keeps the one from before the write.
    fn settle_tree(&mut self) -> Result<()> {
        if !std::mem::take(&mut self.work.tree) {
            return Ok(());
        }
        let old = stored_closure(self.conn)?;
        let new = closure(self.conn)?;
        for (ancestor, descendant) in old.difference(&new) {
            run(
                self.conn,
                "DELETE FROM folder_closure WHERE ancestor = ?1 AND descendant = ?2",
                [ancestor, descendant],
            )?;
        }
        for (ancestor, descendant) in new.difference(&old) {
            run(self.conn, "INSERT INTO folder_closure VALUES (?1, ?2)", [ancestor, descendant])?;
        }
        if old != new {
            self.work.old_closure.get_or_insert(old);
        }
        Ok(())
    }

    /// Recomputes every effective row that this write has touched so far.
    pub(crate) fn settle(&mut self) -> Result<()> {
        // Before the tasks, which count them.
        while let Some(id) = self.work.comments.pop_first() {
            self.project_comment(id)?;
        }
        while let Some(id) = self.work.tasks.pop_first() {
            self.project_task(id)?;
        }
        while let Some(id) = self.work.links.pop_first() {
            self.project_link(id)?;
        }
        while let Some(id) = self.work.attachments.pop_first() {
            self.project_attachment(id)?;
        }
        self.settle_homes()?;
        self.settle_tree()
    }

    fn settle_homes(&mut self) -> Result<()> {
        let starts = std::mem::take(&mut self.work.homes);
        if starts.is_empty() {
            return Ok(());
        }
        let affected = descendants(self.conn, starts)?;
        for task in affected {
            let old: BTreeSet<i64> = homes_of(self.conn, task)?.into_iter().collect();
            let new = compute_homes(self.conn, task)?;
            if old == new {
                continue;
            }
            for folder in old.difference(&new) {
                run(
                    self.conn,
                    "DELETE FROM task_home WHERE folder = ?1 AND task = ?2",
                    [*folder, task],
                )?;
            }
            for folder in new.difference(&old) {
                run(self.conn, "INSERT INTO task_home VALUES (?1, ?2)", [*folder, task])?;
            }
            let entry = self.work.home_pairs.entry(task).or_insert((old, BTreeSet::new()));
            entry.1 = new;
        }
        Ok(())
    }

    /// Recomputes what is left and reports the difference to the state before the write.
    pub(crate) fn finish(mut self, before: Counts, ledger: &mut Ledger) -> Result<ChangeSet> {
        if self.poisoned {
            return Err(StoreError::Poisoned);
        }
        self.settle()?;
        self.keep_news()?;
        let after = ledger.counts(self.conn)?;
        let tasks = self.changed_tasks()?;
        let work = &self.work;
        let mut out = ChangeSet {
            catalog: work.catalog,
            attention: (before.attention != after.attention).then_some(after.attention),
            pending: (before.pending != after.pending).then_some(after.pending),
            ..ChangeSet::default()
        };
        out.tasks.reset = work.reset;
        if !work.reset {
            out.tasks.tasks = tasks.into_iter().map(TaskId).collect();
        }
        if !out.is_empty() {
            crate::view::bump(self.conn, "generation")?;
        }
        out.tasks.generation = crate::view::generation(self.conn)?;
        Ok(out)
    }

    fn changed_tasks(&self) -> Result<BTreeSet<i64>> {
        let work = &self.work;
        let mut changed = BTreeSet::new();
        for (id, (old, new)) in &work.task_pairs {
            if old == new {
                continue;
            }
            changed.insert(*id);
            let parents = |record: &Option<Record>| -> BTreeSet<i64> {
                record.iter().flat_map(|r| &r.task.parents).map(|p| p.0).collect()
            };
            let (before, after) = (parents(old), parents(new));
            if old.is_some() == new.is_some() {
                changed.extend(before.symmetric_difference(&after));
            } else {
                // It appears in or disappears from the lists of its relatives.
                changed.extend(before.union(&after));
                changed.extend(column::<i64>(
                    self.conn,
                    "SELECT child FROM task_parent WHERE parent = ?1",
                    [id],
                )?);
            }
        }
        for (old, new) in work.link_pairs.values().filter(|(old, new)| old != new) {
            for link in old.iter().chain(new) {
                changed.extend([link.predecessor.0, link.successor.0]);
            }
        }
        for (old, new) in work.comment_pairs.values().filter(|(old, new)| old != new) {
            changed.extend(old.iter().chain(new).map(|(task, _)| task.0));
        }
        for (old, new) in work.attachment_pairs.values().filter(|(old, new)| old != new) {
            changed.extend(old.iter().chain(new).map(|(task, _)| task.0));
        }
        changed.extend(work.other_pairs.iter().filter(|(_, (a, b))| a != b).map(|(id, _)| id));
        changed.extend(self.moved_between_scopes()?);
        // Nobody can have shown a task that had no row before and has none now.
        let mut gone = Vec::new();
        for id in &changed {
            let had_row = work.task_pairs.get(id).is_some_and(|(old, _)| old.is_some());
            if !had_row && !exists(self.conn, "SELECT 1 FROM task WHERE lid = ?1", [id])? {
                gone.push(*id);
            }
        }
        changed.retain(|id| !gone.contains(id));
        Ok(changed)
    }

    /// Tasks that entered or left the scope of some folder, because their own folders or those of
    /// a parent task changed, or because folders moved.
    fn moved_between_scopes(&self) -> Result<Vec<i64>> {
        let pairs = &self.work.home_pairs;
        let mut candidates: BTreeSet<i64> =
            pairs.iter().filter(|(_, (old, new))| old != new).map(|(task, _)| *task).collect();
        let Some(old_closure) = &self.work.old_closure else {
            let mut above = HashMap::new();
            let mut out = Vec::new();
            for task in candidates {
                let (old, new) = &pairs[&task];
                if self.scopes(old, &mut above)? != self.scopes(new, &mut above)? {
                    out.push(task);
                }
            }
            return Ok(out);
        };

        let new_closure = stored_closure(self.conn)?;
        let touched: BTreeSet<i64> =
            old_closure.symmetric_difference(&new_closure).map(|(_, folder)| *folder).collect();
        for folder in touched {
            candidates.extend(column::<i64>(
                self.conn,
                "SELECT task FROM task_home WHERE folder = ?1",
                [folder],
            )?);
        }
        let above = |closure: &HashSet<(i64, i64)>| {
            let mut map: HashMap<i64, Vec<i64>> = HashMap::new();
            for (ancestor, descendant) in closure {
                map.entry(*descendant).or_default().push(*ancestor);
            }
            map
        };
        let (mut old_above, mut new_above) = (above(old_closure), above(&new_closure));
        let mut out = Vec::new();
        for task in candidates {
            let new: BTreeSet<i64> = homes_of(self.conn, task)?.into_iter().collect();
            let old = pairs.get(&task).map_or(&new, |(old, _)| old);
            if self.scopes(old, &mut old_above)? != self.scopes(&new, &mut new_above)? {
                out.push(task);
            }
        }
        Ok(out)
    }

    /// All folders whose scope contains a task with these homes. `above` holds the ancestors
    /// found so far.
    fn scopes(
        &self,
        homes: &BTreeSet<i64>,
        above: &mut HashMap<i64, Vec<i64>>,
    ) -> Result<BTreeSet<i64>> {
        let mut out = BTreeSet::new();
        for home in homes {
            if !above.contains_key(home) {
                let found = column::<i64>(
                    self.conn,
                    "SELECT ancestor FROM folder_closure WHERE descendant = ?1",
                    [home],
                )?;
                above.insert(*home, found);
            }
            out.extend(above[home].iter().copied());
        }
        Ok(out)
    }
}

/// Numbers that views show, taken before and after a write.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Counts {
    pub attention: usize,
    pub pending: usize,
}

impl Counts {
    pub fn read(conn: &Connection) -> Result<Self> {
        let count = |states: &str| -> Result<usize> {
            let sql =
                format!("SELECT count(*) FROM outbox WHERE state <= 4 AND state IN ({states})");
            let count: Option<i64> = value(conn, &sql, [])?;
            Ok(count.and_then(|n| usize::try_from(n).ok()).unwrap_or(0))
        };
        Ok(Self { attention: count("3, 4")?, pending: count("0, 1, 2")? })
    }
}

/// Folders of a task as stored, direct and inherited.
pub(crate) fn homes_of(conn: &Connection, task: i64) -> Result<Vec<i64>> {
    column(conn, "SELECT folder FROM task_home WHERE task = ?1", [task])
}

/// Folders of a task and of all tasks above it.
pub(crate) fn compute_homes(conn: &Connection, task: i64) -> Result<BTreeSet<i64>> {
    let mut homes = BTreeSet::new();
    let mut seen = HashSet::from([task]);
    let mut open = vec![task];
    let mut statement = conn.prepare_cached("SELECT folders, parents FROM task WHERE lid = ?1")?;
    while let Some(id) = open.pop() {
        let mut rows = statement.query([id])?;
        if let Some(row) = rows.next()? {
            let (folders, parents): (String, String) = (row.get(0)?, row.get(1)?);
            homes.extend(crate::record::ids_from_text(&folders, |id| id)?);
            let parents = crate::record::ids_from_text(&parents, |id| id)?;
            open.extend(parents.into_iter().filter(|id| seen.insert(*id)));
        }
    }
    Ok(homes)
}

/// The tasks and everything below them.
pub(crate) fn descendants(
    conn: &Connection,
    from: impl IntoIterator<Item = i64>,
) -> Result<BTreeSet<i64>> {
    let mut found: BTreeSet<i64> = from.into_iter().collect();
    let mut open: Vec<i64> = found.iter().copied().collect();
    while let Some(id) = open.pop() {
        let children =
            column::<i64>(conn, "SELECT child FROM task_parent WHERE parent = ?1", [id])?;
        open.extend(children.into_iter().filter(|id| found.insert(*id)));
    }
    Ok(found)
}

fn stored_closure(conn: &Connection) -> Result<HashSet<(i64, i64)>> {
    let pairs = crate::record::collect(
        conn,
        "SELECT ancestor, descendant FROM folder_closure",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    Ok(pairs.into_iter().collect())
}

/// Every pair of a folder and one below it, the folder itself included.
pub(crate) fn closure(conn: &Connection) -> Result<HashSet<(i64, i64)>> {
    let mut parents: HashMap<i64, Vec<i64>> = HashMap::new();
    let edges = crate::record::collect(conn, "SELECT child, parent FROM folder_edge", [], |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
    })?;
    for (child, parent) in edges {
        parents.entry(child).or_default().push(parent);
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

pub(crate) fn task_differs(old: Option<&Task>, new: Option<&Task>) -> bool {
    old.map(|t| (&t.folders, &t.parents)) != new.map(|t| (&t.folders, &t.parents))
}
