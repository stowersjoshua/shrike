//! Notices what others did that concerns the user: a new assignment, or a comment that mentions
//! them. Design: `docs/adr/2026-12-21-news-is-noticed-in-the-store.md`.
//!
//! While answers are taken in, whatever may be news is only collected. At the end of the write it
//! is known in which spaces the tasks are, and [`Tx::keep_news`] decides.

use api::{Id, wire};
use jiff::Timestamp;
use model::{Edit, News, NewsKind};
use rusqlite::{Connection, params};

use crate::Store;
use crate::error::Result;
use crate::intent::{Entry, Slot};
use crate::project::{IN_BIN, PRESENT};
use crate::record::{collect, exists, run, value};
use crate::text;
use crate::tx::Tx;
use crate::view::{View, meta};

/// The account as a whole in the table `watched`.
const ACCOUNT: i64 = 0;
/// What was written just before the end of the first sync may only arrive with the next one.
const OVERLAP: i64 = 60;

/// The signed-in user.
pub(crate) struct Me {
    pub lid: i64,
    pub remote: Id,
}

impl Tx<'_> {
    pub(crate) fn me(&self) -> Result<Option<Me>> {
        let sql = "SELECT c.lid, c.remote_id FROM meta m JOIN contact c ON c.lid = m.value
                   WHERE m.key = 'me'";
        let read = |row: &rusqlite::Row<'_>| {
            Ok(Me { lid: row.get(0)?, remote: Id::from(row.get::<_, String>(1)?) })
        };
        Ok(collect(self.conn, sql, [], read)?.pop())
    }

    /// Somebody else signed in, so the first sync starts again for them.
    pub(crate) fn forget_news(&mut self) -> Result<()> {
        self.conn.execute_batch(
            "DELETE FROM watched;
             DELETE FROM news;
             UPDATE task_base SET mine = iif(
               json_type(json, '$.responsibleIds') IS NULL, NULL, EXISTS (
                 SELECT 1 FROM json_each(task_base.json, '$.responsibleIds')
                 WHERE value = (SELECT c.remote_id FROM meta m JOIN contact c ON c.lid = m.value
                                WHERE m.key = 'me')));",
        )?;
        Ok(())
    }

    /// A write of ours arrived. If it assigned the user, no later answer makes that news.
    pub(crate) fn assigned_by_us(&self, entry: &Entry) -> Result<()> {
        if let Edit::AddAssignee(task, who) = &entry.edit
            && self.me()?.is_some_and(|me| me.lid == who.0)
        {
            run(self.conn, "UPDATE task_base SET mine = 1 WHERE lid = ?1", [task.0])?;
        }
        Ok(())
    }

    /// Whether the user is assigned according to this answer, and what was known before. Returns
    /// what to remember.
    pub(crate) fn note_assignment(
        &mut self,
        lid: i64,
        task: &wire::Task,
        old_state: i64,
        old: Option<bool>,
    ) -> Result<Option<bool>> {
        let Some(assigned) = &task.responsible_ids else { return Ok(old) };
        let Some(me) = self.me()? else { return Ok(old) };
        let mine = assigned.contains(&me.remote);
        if !mine || old == Some(true) {
            return Ok(Some(mine));
        }
        // With an edit that is not settled, the user already sees themselves assigned. It still
        // is not while its own answer is taken in.
        let ours = exists(
            self.conn,
            "SELECT 1 FROM outbox WHERE entity_kind = 0 AND entity = ?1 AND state <= 4
               AND (slot = ?2 AND json_type(edit, '$.AddAssignee') IS NOT NULL
                 OR json_type(edit, '$.CreateTask') IS NOT NULL)",
            params![lid, Slot::Assignee(model::ContactId(me.lid)).key()],
        )?;
        if ours {
            return Ok(Some(true));
        }
        if old == Some(false) && matches!(old_state, PRESENT | IN_BIN) {
            self.work.news.insert((lid, 0), None);
        } else {
            // It was not here, so only its time tells whether something happened to it. A task of
            // the user's own is seen for the first time right after they made it.
            let own = task.author_ids.iter().flatten().any(|author| *author == me.remote);
            if let Some(at) = task.updated_date.filter(|_| !own) {
                self.work.news.insert((lid, 0), Some(at.as_second()));
            }
        }
        Ok(Some(true))
    }

    /// Looks at a comment that was not known before.
    pub(crate) fn note_mention(
        &mut self,
        lid: i64,
        task: i64,
        comment: &wire::Comment,
    ) -> Result<()> {
        let (Some(markup), Some(at)) = (&comment.text, comment.created_date) else { return Ok(()) };
        let markup = text::without_quotes(markup);
        let named = text::mentions(&markup);
        if named.is_empty() {
            return Ok(());
        }
        let Some(me) = self.me()? else { return Ok(()) };
        if comment.author_id.as_ref() == Some(&me.remote) {
            return Ok(());
        }
        for name in named {
            if self.means(&name, &me, task)? {
                self.work.news.insert((task, lid), Some(at.as_second()));
                break;
            }
        }
        Ok(())
    }

    /// Whether a mention is one of the user: by name, as part of a group, or by what they are to
    /// the task.
    fn means(&self, name: &str, me: &Me, task: i64) -> Result<bool> {
        if name == me.remote.as_str() {
            return Ok(true);
        }
        let listed = |json: Option<String>, list: fn(wire::Task) -> Option<Vec<Id>>| {
            let told = json.map(|json| serde_json::from_str(&json)).transpose()?;
            Ok(told.and_then(list).is_some_and(|ids| ids.contains(&me.remote)))
        };
        let base = "SELECT json FROM task_base WHERE lid = ?1";
        match name {
            "@assignees" => {
                listed(value(self.conn, base, [task])?.flatten(), |t| t.responsible_ids)
            }
            "@followers" => listed(value(self.conn, base, [task])?.flatten(), |t| t.follower_ids),
            _ => {
                let sql = "SELECT json FROM contact WHERE remote_id = ?1";
                let group: Option<String> = value(self.conn, sql, [name])?.flatten();
                let group: Option<wire::Contact> =
                    group.map(|json| serde_json::from_str(&json)).transpose()?;
                let members = group.and_then(|group| group.member_ids);
                Ok(members.is_some_and(|ids| ids.contains(&me.remote)))
            }
        }
    }

    /// Decides about everything that was collected in this write.
    pub(crate) fn keep_news(&mut self) -> Result<()> {
        let found = std::mem::take(&mut self.work.news);
        if found.is_empty() || !watched(self.conn, ACCOUNT)? {
            return Ok(());
        }
        for ((task, comment), at) in found {
            if !exists(self.conn, "SELECT 1 FROM task WHERE lid = ?1", [task])? {
                continue;
            }
            if let Some(at) = at
                && self.complete_since(task)?.is_none_or(|since| at < since)
            {
                continue;
            }
            run(
                self.conn,
                "INSERT OR IGNORE INTO news(task, comment) VALUES (?1, ?2)",
                [task, comment],
            )?;
        }
        Ok(())
    }

    /// Since when anything new in the space of a task has to be new in Wrike.
    fn complete_since(&self, task: i64) -> Result<Option<i64>> {
        let since: Option<i64> = value(
            self.conn,
            "SELECT min(w.since) FROM task_home h JOIN folder_closure c ON c.descendant = h.folder
             JOIN watched w ON w.space = c.ancestor WHERE h.task = ?1",
            [task],
        )?
        .flatten();
        let elsewhere = exists(
            self.conn,
            "SELECT 1 FROM task_home h JOIN folder_closure c ON c.descendant = h.folder
             JOIN folder f ON f.lid = c.ancestor WHERE h.task = ?1 AND f.remote_id IN
               (SELECT json_extract(value, '$.id')
                FROM json_each((SELECT value FROM meta WHERE key = 'spaces')))",
            [task],
        )?;
        if since.is_some() || elsewhere {
            return Ok(since);
        }
        // Shared with the user without the space it is in.
        value(self.conn, "SELECT since FROM watched WHERE space = ?1", [ACCOUNT])
    }
}

/// Whether everything was loaded once; see [`Store::synced_at`].
pub(crate) fn is_watched(conn: &Connection) -> Result<bool> {
    watched(conn, ACCOUNT)
}

fn watched(conn: &Connection, space: i64) -> Result<bool> {
    exists(conn, "SELECT 1 FROM watched WHERE space = ?1", [space])
}

/// The spaces that are kept in sync: all of them until the user leaves some out.
fn synced(conn: &Connection) -> Result<Vec<i64>> {
    if let Some(json) = meta::<String>(conn, "synced")? {
        return Ok(serde_json::from_str(&json)?);
    }
    let sql = "SELECT f.lid FROM json_each((SELECT value FROM meta WHERE key = 'spaces')) s
               JOIN folder f ON f.remote_id = json_extract(s.value, '$.id')";
    crate::record::column(conn, sql, [])
}

impl Store {
    /// A sync has ended, and everything was loaded. From now on, what turns up is new. Call it
    /// every time; it writes only if there is a space that it was not told about.
    ///
    /// A space that was added lately may still be loading. Its old tasks are told apart from new
    /// ones by their time.
    pub fn synced_at(&mut self, now: Timestamp) -> Result<()> {
        let mut new = synced(&self.conn)?;
        new.push(ACCOUNT);
        let known: Vec<i64> = crate::record::column(&self.conn, "SELECT space FROM watched", [])?;
        new.retain(|space| !known.contains(space));
        if new.is_empty() {
            return Ok(());
        }
        self.write(|tx| {
            for space in new {
                run(
                    tx.conn,
                    "INSERT INTO watched VALUES (?1, ?2)",
                    [space, now.as_second() - OVERLAP],
                )?;
            }
            Ok(())
        })?;
        Ok(())
    }

    /// See [`model::Backend::take_news`]. When this returns, it is on disk that these were given
    /// out. Whatever is no longer so is left out: a task that was taken away again, a comment that
    /// was deleted.
    pub fn take_news(&mut self) -> Result<Vec<News>> {
        if !self.view().has_news()? {
            return Ok(Vec::new());
        }
        let (news, _) = self.write(|tx| {
            let read = |row: &rusqlite::Row<'_>| {
                let markup: Option<String> = row.get(2)?;
                let what = match markup {
                    Some(markup) => NewsKind::Mentioned {
                        by: row.get::<_, Option<i64>>(3)?.map(model::ContactId),
                        text: text::plain(&text::without_quotes(&markup)),
                    },
                    None => NewsKind::Assigned,
                };
                Ok(News { task: model::TaskId(row.get(0)?), task_title: row.get(1)?, what })
            };
            let news = collect(
                tx.conn,
                "SELECT t.lid, t.title, c.markup, c.author FROM news n
                 LEFT JOIN comment c ON c.lid = n.comment
                 JOIN task t ON t.lid = coalesce(c.task, n.task)
                 WHERE c.lid IS NOT NULL OR (n.comment = 0 AND EXISTS (
                   SELECT 1 FROM task_assignee a WHERE a.task = t.lid
                     AND a.contact = (SELECT value FROM meta WHERE key = 'me')))
                 ORDER BY n.id",
                [],
                read,
            )?;
            run(tx.conn, "DELETE FROM news", [])?;
            Ok(news)
        })?;
        Ok(news)
    }
}

impl View<'_> {
    /// Whether [`Store::take_news`] may have something to give.
    pub fn has_news(&self) -> Result<bool> {
        exists(self.conn, "SELECT 1 FROM news", [])
    }
}
