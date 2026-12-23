//! Taking in what Wrike answered about links.

use std::collections::{BTreeSet, HashMap};

use api::{Id, wire};
use model::LinkId;
use rusqlite::params;

use crate::apply::RequestNo;
use crate::error::Result;
use crate::intent::Entity;
use crate::project::PRESENT;
use crate::record::{collect, link_kind_code, run, value};
use crate::tx::{Known, Tx};
use crate::wire as convert;

impl Tx<'_> {
    /// Compares the link ids that tasks name with the links we have. Creating a link does not
    /// change the time of its tasks, so this is how links made elsewhere are noticed: read
    /// `dependencyIds` for a whole space from time to time and pass the pages here. The tasks
    /// themselves are not touched. Links to load are then listed in [`crate::View::links_to_fetch`].
    pub fn apply_link_scan(&mut self, tasks: &[wire::Task], asked: RequestNo) -> Result<()> {
        self.step(|tx| tx.match_links(tasks, asked))
    }

    pub(crate) fn match_links(&mut self, tasks: &[wire::Task], asked: RequestNo) -> Result<()> {
        struct Known {
            lid: i64,
            state: i64,
            /// Newer than the answer that is being applied.
            fresh: bool,
        }
        let asked = asked.number();
        let read = |row: &rusqlite::Row<'_>| {
            let newest: i64 = row.get(3)?;
            let known = Known { lid: row.get(1)?, state: row.get(2)?, fresh: newest >= asked };
            Ok((row.get::<_, String>(0)?, known))
        };
        // Sorted, so that new links get their numbers in the same order in every run.
        let named: BTreeSet<&str> = tasks
            .iter()
            .flat_map(|task| task.dependency_ids.iter().flatten())
            .map(Id::as_str)
            .collect();
        let mut known: HashMap<String, Known> = HashMap::new();
        for task in tasks.iter().filter(|task| task.dependency_ids.is_some()) {
            let lid: Option<i64> = value(
                self.conn,
                "SELECT lid FROM task_base WHERE remote_id = ?1",
                [task.id.as_str()],
            )?;
            if let Some(lid) = lid {
                known.extend(collect(
                    self.conn,
                    "SELECT remote_id, lid, state, max(fetched_no, acked_no) FROM link_base
                     WHERE (predecessor = ?1 OR successor = ?1) AND remote_id IS NOT NULL",
                    [lid],
                    read,
                )?);
            }
        }
        for (remote, link) in &known {
            if link.state == PRESENT && !link.fresh && !named.contains(remote.as_str()) {
                // Right after a write, a list can show what was before. Until asked, the link counts.
                let sql = "UPDATE link_base SET state = 3, refetch = 1 WHERE lid = ?1";
                run(self.conn, sql, [link.lid])?;
                self.work.links.insert(link.lid);
            }
        }
        for remote in named {
            match known.get(remote) {
                Some(link) if link.state == PRESENT || link.fresh => {}
                _ => {
                    run(
                        self.conn,
                        "INSERT INTO link_base(remote_id, refetch) VALUES (?1, 1)
                         ON CONFLICT(remote_id) DO UPDATE SET refetch = 1
                         WHERE state != 1 AND refetch = 0 AND max(fetched_no, acked_no) < ?2",
                        params![remote, asked],
                    )?;
                }
            }
        }
        Ok(())
    }

    /// Takes in links with all their properties.
    pub fn apply_links(&mut self, links: &[wire::Dependency], asked: RequestNo) -> Result<()> {
        self.step(|tx| {
            for link in links {
                run(
                    tx.conn,
                    "INSERT OR IGNORE INTO link_base(remote_id) VALUES (?1)",
                    [link.id.as_str()],
                )?;
                if let Some(lid) = tx.by_remote("link_base", &link.id)? {
                    tx.store_link(lid, link, asked, false)?;
                }
            }
            Ok(())
        })
    }

    pub(crate) fn store_link(
        &mut self,
        lid: i64,
        link: &wire::Dependency,
        asked: RequestNo,
        confirms: bool,
    ) -> Result<()> {
        if !confirms && !self.is_news("link_base", lid, asked)? {
            return Ok(());
        }
        // Links between projects are not shown, and an answer without both ends is no use.
        let (Some(from), Some(to)) =
            (convert::given(&link.predecessor_id), convert::given(&link.successor_id))
        else {
            return Ok(());
        };
        let (from, to) = (self.lid(Known::Task, from)?, self.lid(Known::Task, to)?);
        run(
            self.conn,
            "UPDATE link_base SET state = 1, refetch = 0, predecessor = ?2, successor = ?3,
               kind = ?4, lag = ?5, fetched_no = ?6, acked_no = iif(?7, ?6, acked_no)
             WHERE lid = ?1",
            params![
                lid,
                from,
                to,
                link_kind_code(convert::link_kind(link.relation_type.as_ref())),
                link.lag_time.unwrap_or(0),
                asked.number(),
                confirms
            ],
        )?;
        self.are_linked(lid, [from, to], confirms)?;
        self.work.links.insert(lid);
        Ok(())
    }

    /// Links that were asked for by id but no longer exist.
    pub fn links_gone(&mut self, links: &[Id], asked: RequestNo) -> Result<()> {
        self.step(|tx| {
            for link in links {
                if let Some(lid) = tx.by_remote("link_base", link)?
                    && tx.is_news("link_base", lid, asked)?
                {
                    run(tx.conn, "UPDATE link_base SET refetch = 0 WHERE lid = ?1", [lid])?;
                    tx.forget_entity(Entity::Link(LinkId(lid)), asked)?;
                }
            }
            Ok(())
        })
    }
}
