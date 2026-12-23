//! What answers show of things: the truth, or for a while an older state.

use std::collections::{BTreeMap, BTreeSet};

use api::{Id, NetError};
use jiff::Timestamp;

use crate::read::{Reader, check_id_list};
use crate::table::{Row, Table};
use crate::world::{FolderRow, Kind, TaskRow, gone};

/// Older versions that some answers still show.
#[derive(Clone, Debug, Default)]
pub(crate) struct Hidden {
    tasks: Older<TaskRow>,
    folders: Older<FolderRow>,
}

type Older<T> = BTreeMap<Id, Vec<Version<T>>>;

#[derive(Clone, Debug)]
struct Version<T> {
    /// Lists show it until then.
    in_lists: Timestamp,
    /// Reads by id show it until then.
    by_id: Timestamp,
    /// `None` stands for "did not exist yet".
    row: Option<T>,
}

impl Hidden {
    /// Remembers how things were before a change.
    pub fn keep(
        &mut self,
        tasks: Vec<(Id, Option<TaskRow>)>,
        folders: Vec<(Id, Option<FolderRow>)>,
        in_lists: Timestamp,
        by_id: Timestamp,
    ) {
        for (id, row) in tasks {
            self.tasks.entry(id).or_default().push(Version { in_lists, by_id, row });
        }
        for (id, row) in folders {
            self.folders.entry(id).or_default().push(Version { in_lists, by_id, row });
        }
    }

    pub fn forget(&mut self, now: Timestamp) {
        forget(&mut self.tasks, now);
        forget(&mut self.folders, now);
    }

    pub fn is_empty(&self) -> bool {
        self.tasks.is_empty() && self.folders.is_empty()
    }
}

fn forget<T>(older: &mut Older<T>, now: Timestamp) {
    older.retain(|_, versions| {
        versions.retain(|version| version.in_lists.max(version.by_id) > now);
        !versions.is_empty()
    });
}

/// The row that lists show, which can be older than the truth.
fn listed<'r, T: Row>(row: &'r T, older: &'r Older<T>, now: Timestamp) -> Option<&'r T> {
    let old = older.get(row.id()).into_iter().flatten().find(|version| version.in_lists > now);
    old.map_or(Some(row), |version| version.row.as_ref())
}

impl<'a> Reader<'a> {
    /// Tasks as reads by id show them, which can be older than the truth too.
    pub fn tasks_by_id(&mut self, ids: &[Id]) -> Result<Vec<&'a TaskRow>, NetError> {
        self.older_by_id(Kind::Task, ids, &self.world.tasks, &self.hidden.tasks)
    }

    pub fn folders_by_id(&mut self, ids: &[Id]) -> Result<Vec<&'a FolderRow>, NetError> {
        self.older_by_id(Kind::Folder, ids, &self.world.folders, &self.hidden.folders)
    }

    fn older_by_id<T: Row>(
        &mut self,
        kind: Kind,
        ids: &[Id],
        table: &'a Table<T>,
        older: &'a Older<T>,
    ) -> Result<Vec<&'a T>, NetError> {
        let now = self.now;
        let old = |id: &Id| older.get(id).into_iter().flatten().find(|v| v.by_id > now);
        if ids.iter().all(|id| old(id).is_none()) {
            return self.by_id(kind, ids, table);
        }
        check_id_list(ids)?;
        let mut rows = Vec::new();
        for id in ids.iter().collect::<BTreeSet<_>>() {
            match old(id) {
                Some(Version { row: Some(row), .. }) => rows.push(row),
                Some(_) => return Err(gone(kind, self.quirks)),
                None => rows.extend(self.by_id(kind, std::slice::from_ref(id), table)?),
            }
        }
        self.rng.shuffle(&mut rows);
        Ok(rows)
    }
}

impl Reader<'_> {
    /// The task that lists show, see [`listed`].
    pub fn listed_row(&self, place: usize) -> Option<&TaskRow> {
        let row = self.world.tasks.at(place)?;
        if self.hidden.tasks.is_empty() {
            return Some(row);
        }
        listed(row, &self.hidden.tasks, self.now)
    }

    pub fn listed_folder<'r>(&'r self, row: &'r FolderRow) -> Option<&'r FolderRow> {
        listed(row, &self.hidden.folders, self.now)
    }

    pub fn by_id<'r, T: Row>(
        &mut self,
        kind: Kind,
        ids: &[Id],
        rows: &'r Table<T>,
    ) -> Result<Vec<&'r T>, NetError> {
        check_id_list(ids)?;
        if ids.len() > self.quirks.most_ids_per_read {
            return Err(NetError::Status {
                code: 400,
                error: None,
                description: "Bad request".into(),
                retry_after: None,
            });
        }
        let mut unique = Vec::with_capacity(ids.len());
        let mut seen = std::collections::HashSet::new();
        for id in ids {
            self.world.check(kind, id, self.quirks)?;
            if seen.insert(id) {
                unique.extend(rows.get(id));
            }
        }
        self.rng.shuffle(&mut unique);
        Ok(unique)
    }

    pub fn copies<T: Row + Clone>(
        &mut self,
        kind: Kind,
        ids: &[Id],
        rows: &Table<T>,
    ) -> Result<Vec<T>, NetError> {
        Ok(self.by_id(kind, ids, rows)?.into_iter().cloned().collect())
    }
}
