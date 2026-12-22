//! Rows of the effective tables as Rust values.

use std::collections::BTreeMap;

use jiff::Timestamp;
use jiff::civil::DateTime;
use model::{
    Attachment, AttachmentId, Comment, CommentId, ContactId, FolderId, Importance, ItemTypeId,
    Link, LinkId, LinkKind, Schedule, StatusGroup, StatusId, SyncState, Task, TaskId,
};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::error::{Result, StoreError};

/// Everything about a task that a snapshot delivers and an edit can change.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Record {
    pub task: Task,
    pub description: String,
    pub followers: Vec<ContactId>,
}

pub(crate) fn damaged(what: &str, value: impl std::fmt::Display) -> StoreError {
    StoreError::Damaged(format!("{what} {value}"))
}

pub(crate) fn time(seconds: i64) -> Result<Timestamp> {
    Timestamp::from_second(seconds).map_err(|_| damaged("time", seconds))
}

/// A readable number that sorts like the date: 20260302090000.
fn date_number(at: DateTime) -> i64 {
    let parts = [at.month(), at.day(), at.hour(), at.minute(), at.second()];
    parts.iter().fold(i64::from(at.year()), |n, part| n * 100 + i64::from(*part))
}

fn date_from_number(number: i64) -> Result<DateTime> {
    let part = |divisor: i64| (number / divisor % 100) as i8;
    let year = i16::try_from(number / 10_000_000_000).map_err(|_| damaged("date", number))?;
    DateTime::new(year, part(100_000_000), part(1_000_000), part(10_000), part(100), part(1), 0)
        .map_err(|_| damaged("date", number))
}

pub(crate) fn ids_to_text(ids: impl IntoIterator<Item = i64>) -> String {
    let mut out = String::new();
    for id in ids {
        if !out.is_empty() {
            out.push(',');
        }
        out.push_str(&id.to_string());
    }
    out
}

pub(crate) fn ids_from_text<T>(text: &str, make: impl Fn(i64) -> T) -> Result<Vec<T>> {
    if text.is_empty() {
        return Ok(Vec::new());
    }
    text.split(',').map(|n| n.parse().map(&make).map_err(|_| damaged("id list", text))).collect()
}

macro_rules! codes {
    ($to:ident, $from:ident, $type:ty, $($variant:path = $code:literal),+ $(,)?) => {
        pub(crate) fn $to(value: $type) -> i64 {
            match value { $($variant => $code),+ }
        }
        pub(crate) fn $from(code: i64) -> Result<$type> {
            match code { $($code => Ok($variant),)+ _ => Err(damaged(stringify!($type), code)) }
        }
    };
}

codes!(
    importance_code,
    importance_from,
    Importance,
    Importance::Low = 0,
    Importance::Normal = 1,
    Importance::High = 2,
);
codes!(
    sync_code,
    sync_from,
    SyncState,
    SyncState::Synced = 0,
    SyncState::Pending = 1,
    SyncState::NeedsAttention = 2,
);
codes!(
    link_kind_code,
    link_kind_from,
    LinkKind,
    LinkKind::FinishToStart = 0,
    LinkKind::StartToStart = 1,
    LinkKind::FinishToFinish = 2,
    LinkKind::StartToFinish = 3,
);
codes!(
    group_code,
    group_from,
    StatusGroup,
    StatusGroup::Active = 0,
    StatusGroup::Completed = 1,
    StatusGroup::Deferred = 2,
    StatusGroup::Canceled = 3,
);

pub(crate) const TASK_COLUMNS: &str = "t.lid, t.title, t.status, t.importance, t.schedule, \
    t.start, t.due, t.duration, t.weekends, t.assignees, t.folders, t.parents, t.rank, t.author, \
    t.created, t.updated, t.completed, t.fields, t.item_type, t.attachment_count, \
    t.comment_count, t.recurring, t.permalink, t.sync";
const TASK_COLUMN_COUNT: usize = 24;

/// Reads a row that starts with [`TASK_COLUMNS`].
pub(crate) fn read_task(row: &Row<'_>) -> Result<Task> {
    let at = |index: usize| -> Result<DateTime> { date_from_number(row.get(index)?) };
    let schedule = match row.get(4)? {
        0 => Schedule::Backlog { duration: row.get(7)? },
        1 => Schedule::Milestone { due: at(6)? },
        2 => Schedule::Planned {
            start: at(5)?,
            due: at(6)?,
            duration: row.get(7)?,
            work_on_weekends: row.get(8)?,
        },
        other => return Err(damaged("schedule", other)),
    };
    let text = |index: usize| -> Result<&str> {
        row.get_ref(index)?.as_str().map_err(|_| damaged("text column", index))
    };
    let fields = match row.get_ref(17)?.as_str_or_null().map_err(|_| damaged("column", 17))? {
        Some(json) => serde_json::from_str(json)?,
        None => BTreeMap::new(),
    };
    Ok(Task {
        id: TaskId(row.get(0)?),
        title: row.get(1)?,
        status: StatusId(row.get(2)?),
        importance: importance_from(row.get(3)?)?,
        schedule,
        assignees: ids_from_text(text(9)?, ContactId)?,
        folders: ids_from_text(text(10)?, FolderId)?,
        parents: ids_from_text(text(11)?, TaskId)?,
        rank: row.get(12)?,
        author: row.get::<_, Option<i64>>(13)?.map(ContactId),
        created: time(row.get(14)?)?,
        updated: time(row.get(15)?)?,
        completed: row.get::<_, Option<i64>>(16)?.map(time).transpose()?,
        fields,
        item_type: row.get::<_, Option<i64>>(18)?.map(ItemTypeId),
        attachment_count: row.get(19)?,
        comment_count: row.get(20)?,
        recurring: row.get(21)?,
        permalink: row.get(22)?,
        sync: sync_from(row.get(23)?)?,
    })
}

pub(crate) fn task(conn: &Connection, id: i64) -> Result<Option<Task>> {
    let sql = format!("SELECT {TASK_COLUMNS} FROM task t WHERE t.lid = ?1");
    let mut statement = conn.prepare_cached(&sql)?;
    let mut rows = statement.query([id])?;
    rows.next()?.map(read_task).transpose()
}

pub(crate) fn record(conn: &Connection, id: i64) -> Result<Option<Record>> {
    let sql = format!(
        "SELECT {TASK_COLUMNS}, x.description, x.followers
         FROM task t JOIN task_text x ON x.lid = t.lid WHERE t.lid = ?1"
    );
    let mut statement = conn.prepare_cached(&sql)?;
    let mut rows = statement.query([id])?;
    let Some(row) = rows.next()? else { return Ok(None) };
    let followers: String = row.get(TASK_COLUMN_COUNT + 1)?;
    Ok(Some(Record {
        task: read_task(row)?,
        description: row.get(TASK_COLUMN_COUNT)?,
        followers: ids_from_text(&followers, ContactId)?,
    }))
}

pub(crate) fn write_task(conn: &Connection, task: &Task) -> Result<()> {
    let (schedule, start, due, duration, weekends) = match task.schedule {
        Schedule::Backlog { duration } => (0, None, None, duration, None),
        Schedule::Milestone { due } => (1, None, Some(due), None, None),
        Schedule::Planned { start, due, duration, work_on_weekends } => {
            (2, Some(start), Some(due), Some(duration), Some(work_on_weekends))
        }
    };
    let fields = match task.fields.is_empty() {
        true => None,
        false => Some(serde_json::to_string(&task.fields)?),
    };
    conn.prepare_cached(
        "INSERT INTO task VALUES
           (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,
            ?24)
         ON CONFLICT(lid) DO UPDATE SET
           title=?2, status=?3, importance=?4, schedule=?5, start=?6, due=?7, duration=?8,
           weekends=?9, assignees=?10, folders=?11, parents=?12, rank=?13, author=?14, created=?15,
           updated=?16, completed=?17, fields=?18, item_type=?19, attachment_count=?20,
           comment_count=?21, recurring=?22, permalink=?23, sync=?24",
    )?
    .execute(params![
        task.id.0,
        task.title,
        task.status.0,
        importance_code(task.importance),
        schedule,
        start.map(date_number),
        due.map(date_number),
        duration,
        weekends,
        ids_to_text(task.assignees.iter().map(|i| i.0)),
        ids_to_text(task.folders.iter().map(|i| i.0)),
        ids_to_text(task.parents.iter().map(|i| i.0)),
        task.rank,
        task.author.map(|i| i.0),
        task.created.as_second(),
        task.updated.as_second(),
        task.completed.map(|t| t.as_second()),
        fields,
        task.item_type.map(|i| i.0),
        task.attachment_count,
        task.comment_count,
        task.recurring,
        task.permalink,
        sync_code(task.sync),
    ])?;
    Ok(())
}

pub(crate) const LINK_COLUMNS: &str = "l.lid, l.predecessor, l.successor, l.kind, l.lag";

pub(crate) fn read_link(row: &Row<'_>) -> Result<Link> {
    Ok(Link {
        id: LinkId(row.get(0)?),
        predecessor: TaskId(row.get(1)?),
        successor: TaskId(row.get(2)?),
        kind: link_kind_from(row.get(3)?)?,
        lag: row.get(4)?,
    })
}

pub(crate) fn link(conn: &Connection, id: i64) -> Result<Option<Link>> {
    let sql = format!("SELECT {LINK_COLUMNS} FROM link l WHERE l.lid = ?1");
    let mut statement = conn.prepare_cached(&sql)?;
    let mut rows = statement.query([id])?;
    rows.next()?.map(read_link).transpose()
}

pub(crate) fn links_of(conn: &Connection, task: i64) -> Result<Vec<Link>> {
    let sql = format!(
        "SELECT {LINK_COLUMNS} FROM link l WHERE l.predecessor = ?1 OR l.successor = ?1
         ORDER BY l.lid"
    );
    collect(conn, &sql, [task], read_link)
}

pub(crate) const COMMENT_COLUMNS: &str =
    "c.lid, c.author, c.created, c.edited, c.markup, c.reply_to, c.sync";

pub(crate) fn read_comment(row: &Row<'_>) -> Result<Comment> {
    Ok(Comment {
        id: CommentId(row.get(0)?),
        author: row.get::<_, Option<i64>>(1)?.map(ContactId),
        created: time(row.get(2)?)?,
        edited: row.get(3)?,
        markup: row.get(4)?,
        reply_to: row.get::<_, Option<i64>>(5)?.map(CommentId),
        sync: sync_from(row.get(6)?)?,
    })
}

/// The comment and its task.
pub(crate) fn comment(conn: &Connection, id: i64) -> Result<Option<(TaskId, Comment)>> {
    let sql = format!("SELECT {COMMENT_COLUMNS}, c.task FROM comment c WHERE c.lid = ?1");
    let mut statement = conn.prepare_cached(&sql)?;
    let mut rows = statement.query([id])?;
    let Some(row) = rows.next()? else { return Ok(None) };
    Ok(Some((TaskId(row.get(7)?), read_comment(row)?)))
}

pub(crate) const ATTACHMENT_COLUMNS: &str =
    "a.lid, a.name, a.content_type, a.size, a.author, a.created, a.version, a.sync";

pub(crate) fn read_attachment(row: &Row<'_>) -> Result<Attachment> {
    Ok(Attachment {
        id: AttachmentId(row.get(0)?),
        name: row.get(1)?,
        content_type: row.get(2)?,
        size: row.get::<_, Option<i64>>(3)?.and_then(|n| u64::try_from(n).ok()),
        author: row.get::<_, Option<i64>>(4)?.map(ContactId),
        created: time(row.get(5)?)?,
        version: row.get(6)?,
        sync: sync_from(row.get(7)?)?,
    })
}

/// The attachment and its task.
pub(crate) fn attachment(conn: &Connection, id: i64) -> Result<Option<(TaskId, Attachment)>> {
    let sql = format!("SELECT {ATTACHMENT_COLUMNS}, a.task FROM attachment a WHERE a.lid = ?1");
    let mut statement = conn.prepare_cached(&sql)?;
    let mut rows = statement.query([id])?;
    let Some(row) = rows.next()? else { return Ok(None) };
    Ok(Some((TaskId(row.get(8)?), read_attachment(row)?)))
}

/// Runs a query and turns every row into a value.
pub(crate) fn collect<T>(
    conn: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
    read: impl Fn(&Row<'_>) -> Result<T>,
) -> Result<Vec<T>> {
    let mut statement = conn.prepare_cached(sql)?;
    let mut rows = statement.query(params)?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        out.push(read(row)?);
    }
    Ok(out)
}

/// The first column of every row.
pub(crate) fn column<T: rusqlite::types::FromSql>(
    conn: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
) -> Result<Vec<T>> {
    collect(conn, sql, params, |row| Ok(row.get(0)?))
}

/// The first column of the first row, if there is one.
pub(crate) fn value<T: rusqlite::types::FromSql>(
    conn: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
) -> Result<Option<T>> {
    Ok(conn.prepare_cached(sql)?.query_row(params, |row| row.get(0)).optional()?)
}

pub(crate) fn exists(conn: &Connection, sql: &str, params: impl rusqlite::Params) -> Result<bool> {
    Ok(conn.prepare_cached(sql)?.exists(params)?)
}

pub(crate) fn run(conn: &Connection, sql: &str, params: impl rusqlite::Params) -> Result<usize> {
    Ok(conn.prepare_cached(sql)?.execute(params)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_survive_as_numbers() {
        let at = jiff::civil::date(2026, 3, 2).at(9, 5, 7, 0);
        assert_eq!(date_number(at), 20_260_302_090_507);
        assert_eq!(date_from_number(date_number(at)).unwrap(), at);
        assert!(date_from_number(20_261_302_000_000).is_err());
        assert!(date_from_number(0).is_err());
    }
}
