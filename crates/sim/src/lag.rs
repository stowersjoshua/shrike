//! What answers show of things: the truth, or for a while an older state.

use std::collections::{BTreeMap, BTreeSet};

use api::{Id, NetError};
use jiff::Timestamp;

use crate::read::{Reader, check_id_list};
use crate::table::{Row, Table};
use crate::world::{Kind, TaskRow, gone};

/// Older versions of tasks that some answers still show.
pub(crate) type Hidden = BTreeMap<Id, Vec<Version>>;

#[derive(Clone, Debug)]
pub(crate) struct Version {
    /// Lists show it until then.
    pub in_lists: Timestamp,
    /// Reads by id show it until then.
    pub by_id: Timestamp,
    /// `None` stands for "did not exist yet".
    pub row: Option<TaskRow>,
}

impl<'a> Reader<'a> {
    /// Tasks as reads by id show them, which can be older than the truth too.
    pub fn tasks_by_id(&mut self, ids: &[Id]) -> Result<Vec<&'a TaskRow>, NetError> {
        let (world, hidden, now) = (self.world, self.hidden, self.now);
        let old = |id: &Id| hidden.get(id).into_iter().flatten().find(|v| v.by_id > now);
        if ids.iter().all(|id| old(id).is_none()) {
            return self.by_id(Kind::Task, ids, &world.tasks);
        }
        check_id_list(ids)?;
        let mut rows = Vec::new();
        for id in ids.iter().collect::<BTreeSet<_>>() {
            match old(id) {
                Some(Version { row: Some(row), .. }) => rows.push(row),
                Some(_) => return Err(gone(Kind::Task, self.quirks)),
                None => {
                    rows.extend(self.by_id(Kind::Task, std::slice::from_ref(id), &world.tasks)?)
                }
            }
        }
        self.rng.shuffle(&mut rows);
        Ok(rows)
    }
}

impl Reader<'_> {
    /// The row that lists show, which can be older than the truth.
    pub fn listed_row(&self, place: usize) -> Option<&TaskRow> {
        let row = self.world.tasks.at(place)?;
        if self.hidden.is_empty() {
            return Some(row);
        }
        let old = self.hidden.get(&row.id).into_iter().flatten().find(|v| v.in_lists > self.now);
        old.map_or(Some(row), |version| version.row.as_ref())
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
