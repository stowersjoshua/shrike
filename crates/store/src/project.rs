//! Effective rows: server state with the user's edits replayed on top.

use std::collections::BTreeMap;

use api::wire;
use jiff::Timestamp;
use model::replay::{self, Effect};
use model::{
    Attachment, AttachmentId, Catalog, Comment, CommentId, ContactId, Edit, FieldId, FieldKind,
    FieldValue, FolderId, ItemTypeId, Link, LinkId, NewTask, StatusId, SyncState, Task, TaskId,
};
use rusqlite::{OptionalExtension, params};

use crate::error::Result;
use crate::intent::{Entity, Entry, folded, unsettled_of, unsettled_of_task};
use crate::record::{self, Record, link_kind_from, run, sync_code, value};
use crate::text::plain;
use crate::tx::{Known, Tx, note, task_differs};
use crate::wire as convert;

/// `state` columns of the base tables.
pub(crate) const UNKNOWN: i64 = 0;
pub(crate) const PRESENT: i64 = 1;
pub(crate) const IN_BIN: i64 = 2;
pub(crate) const GONE: i64 = 3;

fn sync_state(entries: &[Entry]) -> SyncState {
    if entries.iter().any(|e| e.state.needs_attention()) {
        SyncState::NeedsAttention
    } else if entries.is_empty() {
        SyncState::Synced
    } else {
        SyncState::Pending
    }
}

impl Tx<'_> {
    /// What Wrike has, without the user's edits, and whether it is outside the recycle bin.
    pub(crate) fn base_record(&mut self, id: i64) -> Result<Option<(Record, bool)>> {
        let row: Option<(i64, Option<String>)> = self
            .conn
            .prepare_cached("SELECT state, json FROM task_base WHERE lid = ?1")?
            .query_row([id], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()?;
        let Some((state @ (PRESENT | IN_BIN), Some(json))) = row else { return Ok(None) };
        let told: wire::Task = serde_json::from_str(&json)?;
        Ok(Some((self.resolve_task(id, told)?, state == PRESENT)))
    }

    pub(crate) fn resolve_task(&mut self, id: i64, told: wire::Task) -> Result<Record> {
        let contacts = |ids: Vec<i64>| ids.into_iter().map(ContactId).collect::<Vec<_>>();
        let status = self.status_lid(
            convert::given(&told.custom_status_id),
            convert::group(told.status.as_ref()),
        )?;
        let mut fields = BTreeMap::new();
        for told in told.custom_fields.iter().flatten() {
            let field = FieldId(self.lid(Known::Field, &told.id)?);
            let catalog = self.catalog()?;
            let kind = catalog.fields.get(&field).map(|f| &f.kind);
            if let Some(value) = self.field_value(kind, told)? {
                fields.insert(field, value);
            }
        }
        // The account's root is no place of its own; tasks that are only subtasks can be in it.
        let root = crate::view::root_folder(self.conn)?;
        let mut folders = told.parent_ids.unwrap_or_default();
        folders.retain(|folder| root.as_deref() != Some(folder.as_str()));
        let author = told.author_ids.iter().flatten().next();
        let created = told.created_date.unwrap_or(Timestamp::UNIX_EPOCH);
        let task = Task {
            id: TaskId(id),
            title: told.title.unwrap_or_default(),
            status: StatusId(status),
            importance: convert::importance(told.importance.as_ref()),
            schedule: convert::schedule(told.dates.as_ref()),
            assignees: contacts(
                self.lids(Known::Contact, told.responsible_ids.as_deref().unwrap_or_default())?,
            ),
            folders: self.lids(Known::Folder, &folders)?.into_iter().map(FolderId).collect(),
            parents: self
                .lids(Known::Task, told.super_task_ids.as_deref().unwrap_or_default())?
                .into_iter()
                .map(TaskId)
                .collect(),
            rank: told.priority.unwrap_or_default(),
            author: author.map(|a| self.lid(Known::Contact, a)).transpose()?.map(ContactId),
            created,
            updated: told.updated_date.unwrap_or(created),
            completed: told.completed_date,
            fields,
            item_type: convert::given(&told.custom_item_type_id)
                .map(|t| self.lid(Known::ItemType, t))
                .transpose()?
                .map(ItemTypeId),
            attachment_count: count(told.attachment_count),
            comment_count: 0,
            recurring: told.recurrent.unwrap_or(false),
            permalink: told.permalink,
            sync: SyncState::Synced,
        };
        Ok(Record {
            task,
            description: told.description.unwrap_or_default(),
            followers: contacts(
                self.lids(Known::Contact, told.follower_ids.as_deref().unwrap_or_default())?,
            ),
        })
    }

    /// Reads Wrike's text form of a field value. `None` means that the field is not set.
    fn field_value(
        &mut self,
        kind: Option<&FieldKind>,
        told: &wire::CustomFieldValue,
    ) -> Result<Option<FieldValue>> {
        let Some(text) = told.value.as_deref().filter(|text| !text.is_empty()) else {
            return Ok(None);
        };
        let raw = || FieldValue::Raw(text.to_owned());
        Ok(Some(match kind {
            None | Some(FieldKind::Other) => raw(),
            Some(FieldKind::Text) => {
                let text = plain(text);
                if text.is_empty() {
                    return Ok(None);
                }
                FieldValue::Text(text)
            }
            Some(
                FieldKind::Number { .. }
                | FieldKind::Percentage { .. }
                | FieldKind::Currency { .. },
            ) => match is_decimal(text) {
                true => FieldValue::Number(text.to_owned()),
                false => raw(),
            },
            Some(FieldKind::Date) => text.parse().map_or_else(|_| raw(), FieldValue::Date),
            Some(FieldKind::Duration) => minutes(text).map_or_else(raw, FieldValue::Duration),
            Some(FieldKind::Checkbox) => text.parse().map_or_else(|_| raw(), FieldValue::Checkbox),
            Some(FieldKind::Dropdown { .. }) => FieldValue::Choice(text.to_owned()),
            Some(FieldKind::MultiSelect { .. }) => match told.choices() {
                Some(choices) if choices.is_empty() => return Ok(None),
                Some(choices) => FieldValue::Choices(choices),
                None => raw(),
            },
            Some(FieldKind::Contacts) => {
                let ids = self.lids(Known::Contact, &told.contacts())?;
                FieldValue::Contacts(ids.into_iter().map(ContactId).collect())
            }
        }))
    }

    /// Replays edits on a task, but for those that are `held` back. `None` if the task is not
    /// visible afterward.
    pub(crate) fn replay_without(
        &mut self,
        id: i64,
        base: Option<(Record, bool)>,
        entries: &[Entry],
        held: impl Fn(&Entry) -> bool,
    ) -> Result<Option<Record>> {
        let (mut record, mut visible) = match base {
            Some((record, visible)) => (Some(record), visible),
            None => (None, false),
        };
        let catalog: std::sync::Arc<Catalog> = self.catalog()?;
        for entry in entries.iter().filter(|e| e.shows() && !held(e)) {
            let edit = folded(self.conn, entry)?;
            let cx = replay::Context {
                catalog: &catalog,
                at: entry.created,
                rank: entry.rank.as_deref(),
            };
            if let Edit::CreateTask(new) = edit {
                if entry.entity == Entity::Task(TaskId(id)) && record.is_none() {
                    let new = NewTask { status: new.status.or(entry.status), ..new };
                    let task = replay::create(TaskId(id), &new, None, &cx);
                    let description = new.description;
                    record = Some(Record { task, description, followers: Vec::new() });
                    visible = true;
                }
                continue;
            }
            let Some(record) = record.as_mut() else { continue };
            match &edit {
                Edit::SetDescription(task, markup) if task.0 == id => {
                    record.description.clone_from(markup);
                }
                _ => match replay::apply(&mut record.task, &edit, &cx) {
                    Effect::Deleted => visible = false,
                    Effect::Restored => visible = true,
                    Effect::Changed | Effect::Unchanged => {}
                },
            }
        }
        if let Some(record) = record.as_mut() {
            record.task.sync = sync_state(entries);
        }
        Ok(record.filter(|_| visible))
    }

    pub(crate) fn project_task(&mut self, id: i64) -> Result<()> {
        let base = self.base_record(id)?;
        let entries = unsettled_of_task(self.conn, id)?;
        let mut new = self.replay_task(id, base, &entries)?;
        if let Some(new) = &mut new {
            // Wrike does not tell the number, so it is what we have ourselves.
            let sql = "SELECT count(*) FROM comment WHERE task = ?1";
            new.task.comment_count = value(self.conn, sql, [id])?.unwrap_or(0);
        }
        let old = record::record(self.conn, id)?;
        if old == new {
            return Ok(());
        }
        self.write_record(id, old.as_ref(), new.as_ref())?;
        if old.is_some() != new.is_some() {
            // A link is only shown while both of its tasks are.
            self.work.links.extend(record::column::<i64>(
                self.conn,
                "SELECT lid FROM link_base WHERE predecessor = ?1 OR successor = ?1
                 UNION SELECT o.entity FROM outbox_target x JOIN outbox o ON o.seq = x.seq
                   WHERE x.kind = 0 AND x.lid = ?1 AND o.entity_kind = 1",
                [id],
            )?);
        }
        if task_differs(old.as_ref().map(|r| &r.task), new.as_ref().map(|r| &r.task)) {
            self.work.homes.insert(id);
        }
        note(&mut self.work.task_pairs, id, old, new);
        Ok(())
    }

    fn write_record(&self, id: i64, old: Option<&Record>, new: Option<&Record>) -> Result<()> {
        let conn = self.conn;
        self.write_index(
            "task_parent",
            "parent",
            "child",
            id,
            old.map(|r| r.task.parents.iter().map(|p| p.0).collect()),
            new.map(|r| r.task.parents.iter().map(|p| p.0).collect()),
        )?;
        self.write_index(
            "task_assignee",
            "contact",
            "task",
            id,
            old.map(|r| r.task.assignees.iter().map(|p| p.0).collect()),
            new.map(|r| r.task.assignees.iter().map(|p| p.0).collect()),
        )?;
        let Some(new) = new else {
            for table in ["task", "task_text", "task_title"] {
                run(conn, &format!("DELETE FROM {table} WHERE lid = ?1"), [id])?;
            }
            run(conn, "DELETE FROM search_task WHERE rowid = ?1", [id])?;
            return Ok(());
        };
        if old.map(|r| &r.task) != Some(&new.task) {
            record::write_task(conn, &new.task)?;
        }
        let same_title = old.is_some_and(|r| r.task.title == new.task.title);
        let same_text = old.is_some_and(|r| r.description == new.description);
        if !same_text || old.is_none_or(|r| r.followers != new.followers) {
            run(
                conn,
                "INSERT INTO task_text VALUES (?1, ?2, ?3)
                 ON CONFLICT(lid) DO UPDATE SET followers = ?2, description = ?3",
                params![
                    id,
                    record::ids_to_text(new.followers.iter().map(|f| f.0)),
                    new.description
                ],
            )?;
        }
        let closed = new.task.completed.is_some();
        if !same_title || old.is_none_or(|r| r.task.completed.is_some() != closed) {
            run(
                conn,
                "INSERT INTO task_title VALUES (?1, ?2, ?3)
                 ON CONFLICT(lid) DO UPDATE SET closed = ?2, title = ?3",
                params![id, closed, new.task.title],
            )?;
        }
        if !(same_title && same_text) {
            if old.is_some() {
                run(conn, "DELETE FROM search_task WHERE rowid = ?1", [id])?;
            }
            run(
                conn,
                "INSERT INTO search_task(rowid, title, body) VALUES (?1, ?2, ?3)",
                params![id, new.task.title, plain(&new.description)],
            )?;
        }
        Ok(())
    }

    /// Updates a table of pairs in which `id` is the second column.
    fn write_index(
        &self,
        table: &str,
        first: &str,
        second: &str,
        id: i64,
        old: Option<Vec<i64>>,
        new: Option<Vec<i64>>,
    ) -> Result<()> {
        let (old, new) = (old.unwrap_or_default(), new.unwrap_or_default());
        for gone in old.iter().filter(|x| !new.contains(x)) {
            let sql = format!("DELETE FROM {table} WHERE {first} = ?1 AND {second} = ?2");
            run(self.conn, &sql, [*gone, id])?;
        }
        for added in new.iter().filter(|x| !old.contains(x)) {
            run(self.conn, &format!("INSERT INTO {table} VALUES (?1, ?2)"), [*added, id])?;
        }
        Ok(())
    }

    pub(crate) fn base_link(&self, id: i64) -> Result<Option<Link>> {
        let found = record::collect(
            self.conn,
            "SELECT predecessor, successor, kind, lag FROM link_base
             WHERE lid = ?1 AND state = 1",
            [id],
            |row| {
                Ok(Link {
                    id: LinkId(id),
                    predecessor: TaskId(row.get(0)?),
                    successor: TaskId(row.get(1)?),
                    kind: link_kind_from(row.get(2)?)?,
                    lag: row.get(3)?,
                })
            },
        )?;
        Ok(found.into_iter().next())
    }

    pub(crate) fn project_link(&mut self, id: i64) -> Result<()> {
        let mut links: Vec<Link> = self.base_link(id)?.into_iter().collect();
        let is_new = links.is_empty();
        self.links_like(id)?;
        for entry in unsettled_of(self.conn, Entity::Link(LinkId(id)))? {
            if entry.shows() {
                let edit = folded(self.conn, &entry)?;
                replay::apply_to_links(&mut links, &edit, LinkId(id));
            }
        }
        let mut new = links.pop();
        if let Some(link) = new {
            let both = "SELECT count(*) = 2 FROM task WHERE lid IN (?1, ?2)";
            let ends = [link.predecessor.0, link.successor.0];
            if value(self.conn, both, ends)? != Some(true) || is_new && self.has_other(&link)? {
                new = None;
            }
        }
        let old = record::link(self.conn, id)?;
        if old == new {
            return Ok(());
        }
        match new {
            Some(link) => run(
                self.conn,
                "INSERT INTO link VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT(lid) DO UPDATE SET
                   predecessor = ?2, successor = ?3, kind = ?4, lag = ?5",
                params![
                    id,
                    link.predecessor.0,
                    link.successor.0,
                    record::link_kind_code(link.kind),
                    link.lag
                ],
            )?,
            None => run(self.conn, "DELETE FROM link WHERE lid = ?1", [id])?,
        };
        note(&mut self.work.link_pairs, id, old, new);
        Ok(())
    }

    pub(crate) fn base_comment(&mut self, id: i64) -> Result<Option<(TaskId, Comment)>> {
        let row: Option<(i64, String, bool)> = self
            .conn
            .prepare_cached(
                "SELECT task, json, edited FROM comment_base WHERE lid = ?1 AND state = 1",
            )?
            .query_row([id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .optional()?;
        let Some((task, json, edited)) = row else { return Ok(None) };
        let told: wire::Comment = serde_json::from_str(&json)?;
        let author =
            convert::given(&told.author_id).map(|a| self.lid(Known::Contact, a)).transpose()?;
        // The first comment of a thread may be older than what was loaded.
        let reply_to = match convert::given(&told.root_comment_id) {
            Some(root) => value(
                self.conn,
                "SELECT lid FROM comment_base WHERE remote_id = ?1 AND state = 1",
                [root.as_str()],
            )?,
            None => None,
        };
        let comment = Comment {
            id: CommentId(id),
            author: author.map(ContactId),
            created: told.created_date.unwrap_or(Timestamp::UNIX_EPOCH),
            edited,
            markup: told.text.unwrap_or_default(),
            reply_to: reply_to.map(CommentId),
            sync: SyncState::Synced,
        };
        Ok(Some((TaskId(task), comment)))
    }

    pub(crate) fn project_comment(&mut self, id: i64) -> Result<()> {
        let mut new = self.base_comment(id)?;
        let entries = unsettled_of(self.conn, Entity::Comment(CommentId(id)))?;
        for entry in entries.iter().filter(|e| e.shows()) {
            match (folded(self.conn, entry)?, &mut new) {
                (Edit::AddComment { task, markup, reply_to }, None) => {
                    let comment = Comment {
                        id: CommentId(id),
                        author: self.catalog()?.me,
                        created: entry.created,
                        edited: false,
                        markup,
                        reply_to,
                        sync: SyncState::Pending,
                    };
                    new = Some((task, comment));
                }
                (Edit::ChangeComment { markup, .. }, Some((_, comment))) => {
                    comment.edited |= comment.markup != markup;
                    comment.markup = markup;
                }
                (Edit::DeleteComment(_), _) => new = None,
                _ => {}
            }
        }
        if let Some((_, comment)) = &mut new {
            comment.sync = sync_state(&entries);
        }
        let old = record::comment(self.conn, id)?;
        if old == new {
            return Ok(());
        }
        let conn = self.conn;
        if old.is_some() {
            run(conn, "DELETE FROM comment WHERE lid = ?1", [id])?;
            run(conn, "DELETE FROM search_comment WHERE rowid = ?1", [id])?;
        }
        if let Some((task, comment)) = &new {
            run(
                conn,
                "INSERT INTO comment VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    id,
                    task.0,
                    comment.author.map(|a| a.0),
                    comment.created.as_second(),
                    comment.edited,
                    comment.markup,
                    comment.reply_to.map(|r| r.0),
                    sync_code(comment.sync)
                ],
            )?;
            run(
                conn,
                "INSERT INTO search_comment(rowid, body) VALUES (?1, ?2)",
                params![id, plain(&comment.markup)],
            )?;
        }
        if old.is_some() != new.is_some() {
            // Its row has the number of comments.
            self.work.tasks.extend(old.iter().chain(&new).map(|(task, _)| task.0));
        }
        note(&mut self.work.comment_pairs, id, old, new);
        Ok(())
    }

    pub(crate) fn project_attachment(&mut self, id: i64) -> Result<()> {
        let row: Option<(i64, String)> = self
            .conn
            .prepare_cached("SELECT task, json FROM attachment_base WHERE lid = ?1 AND state = 1")?
            .query_row([id], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()?;
        let mut new = None;
        if let Some((task, json)) = row {
            let told: wire::Attachment = serde_json::from_str(&json)?;
            let author =
                convert::given(&told.author_id).map(|a| self.lid(Known::Contact, a)).transpose()?;
            let attachment = Attachment {
                id: AttachmentId(id),
                name: told.name.unwrap_or_default(),
                content_type: told.content_type,
                size: told.size.and_then(|bytes| u64::try_from(bytes).ok()),
                author: author.map(ContactId),
                created: told.created_date.unwrap_or(Timestamp::UNIX_EPOCH),
                version: told.version.map_or(1, |v| count(Some(v))),
                sync: SyncState::Synced,
            };
            new = Some((TaskId(task), attachment));
        }
        let entries = unsettled_of(self.conn, Entity::Attachment(AttachmentId(id)))?;
        for entry in entries.iter().filter(|e| e.shows()) {
            if let (Edit::AddAttachment { task, path }, None) = (&entry.edit, &new) {
                let name = path.file_name().unwrap_or(path.as_os_str());
                let attachment = Attachment {
                    id: AttachmentId(id),
                    name: name.to_string_lossy().into_owned(),
                    content_type: None,
                    size: None,
                    author: self.catalog()?.me,
                    created: entry.created,
                    version: 1,
                    sync: SyncState::Pending,
                };
                new = Some((*task, attachment));
            }
        }
        if let Some((_, attachment)) = &mut new {
            attachment.sync = sync_state(&entries);
        }
        let old = record::attachment(self.conn, id)?;
        if old == new {
            return Ok(());
        }
        run(self.conn, "DELETE FROM attachment WHERE lid = ?1", [id])?;
        if let Some((task, a)) = &new {
            run(
                self.conn,
                "INSERT INTO attachment VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    id,
                    task.0,
                    a.name,
                    a.name.to_lowercase(),
                    a.content_type,
                    a.size.and_then(|n| i64::try_from(n).ok()),
                    a.author.map(|a| a.0),
                    a.created.as_second(),
                    a.version,
                    sync_code(a.sync)
                ],
            )?;
        }
        note(&mut self.work.attachment_pairs, id, old, new);
        Ok(())
    }
}

fn count(number: Option<i64>) -> u32 {
    number.and_then(|n| u32::try_from(n).ok()).unwrap_or(0)
}

fn is_decimal(text: &str) -> bool {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let (whole, part) = digits.split_once('.').unwrap_or((digits, "0"));
    let all_digits = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
    all_digits(whole) && all_digits(part)
}

/// Reads `HH:MM`, where the hours can exceed 99.
fn minutes(text: &str) -> Option<i64> {
    let (hours, minutes) = text.split_once(':')?;
    let minutes: i64 = Some(minutes).filter(|m| m.len() == 2)?.parse().ok()?;
    let hours: i64 = hours.parse().ok()?;
    let valid = hours >= 0 && (0..60).contains(&minutes);
    hours.checked_mul(60)?.checked_add(minutes).filter(|_| valid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_durations_are_strict() {
        for good in ["0", "-3", "1250.5", "007"] {
            assert!(is_decimal(good), "{good}");
        }
        for bad in ["", "-", "1,5", "1.", ".5", "1e3", "12:30"] {
            assert!(!is_decimal(bad), "{bad}");
        }
        assert_eq!(minutes("528:00"), Some(31_680));
        assert_eq!(minutes("01:05"), Some(65));
        assert_eq!(minutes("-1:00"), None);
        assert_eq!(minutes("1:5"), None);
        assert_eq!(minutes("1:75"), None);
    }
}
