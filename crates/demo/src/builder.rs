//! Turns compact tables of rows into tasks.

use std::collections::BTreeMap;

use jiff::civil::Date;
use jiff::{SignedDuration, Timestamp, ZonedDateTime};
use model::{
    Approval, ApprovalId, ApprovalStatus, Attachment, AttachmentId, Catalog, Comment, CommentId,
    ContactId, FieldId, FieldValue, FolderId, Importance, Link, LinkId, LinkKind, MINUTES_PER_DAY,
    Schedule, StatusGroup, StatusId, SyncState, Task, TaskId, calendar,
};

use crate::clock::DEMO_MONDAY;
use crate::dataset::{DataSet, Record, Seed};
use crate::known::people::RAVI;

/// When a row happens. Days count from the demo's today; 0 is Monday 2027-01-18.
#[derive(Clone, Copy, Debug)]
pub(crate) enum When {
    /// First day, and length in calendar days.
    Span(i32, i32),
    Point(i32),
    Never,
}

/// One line of a plan. `depth` nests it under the closest line above with a smaller depth.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Row {
    depth: usize,
    title: &'static str,
    status: StatusId,
    who: &'static [ContactId],
    when: When,
}

pub(crate) const fn span(
    depth: usize,
    title: &'static str,
    status: StatusId,
    who: &'static [ContactId],
    first: i32,
    days: i32,
) -> Row {
    Row { depth, title, status, who, when: When::Span(first, days) }
}

pub(crate) const fn point(
    depth: usize,
    title: &'static str,
    status: StatusId,
    who: &'static [ContactId],
    day: i32,
) -> Row {
    Row { depth, title, status, who, when: When::Point(day) }
}

pub(crate) const fn undated(
    depth: usize,
    title: &'static str,
    status: StatusId,
    who: &'static [ContactId],
) -> Row {
    Row { depth, title, status, who, when: When::Never }
}

pub(crate) struct Builder {
    pub(crate) catalog: Catalog,
    now: ZonedDateTime,
    /// Monday of the current week.
    monday: Date,
    records: BTreeMap<TaskId, Record>,
    links: Vec<Link>,
    seeds: Vec<Seed>,
    next_rank: u64,
    next_comment: i64,
    next_attachment: i64,
    next_approval: i64,
}

impl Builder {
    pub(crate) fn new(now: ZonedDateTime) -> Self {
        let weekday = i64::from(now.date().weekday().to_monday_zero_offset());
        let days = calendar::days_between(DEMO_MONDAY, now.date()) - weekday;
        Self {
            catalog: Catalog::default(),
            now,
            monday: calendar::add_days(DEMO_MONDAY, days),
            records: BTreeMap::new(),
            links: Vec::new(),
            seeds: Vec::new(),
            next_rank: 0,
            next_comment: 1,
            next_attachment: 1,
            next_approval: 1,
        }
    }

    pub(crate) fn day(&self, day: i32) -> Date {
        calendar::add_days(self.monday, i64::from(day))
    }

    /// Wall-clock time in the user's zone. Never later than now, because on a real clock the
    /// current week may have only just begun.
    pub(crate) fn past(&self, day: i32, hour: i8, minute: i8) -> Timestamp {
        let now = self.now.timestamp();
        self.day(day)
            .at(hour, minute, 0, 0)
            .to_zoned_datetime(self.now.time_zone().clone())
            .map_or(now, |at| at.timestamp().min(now))
    }

    /// Starts and ends on working days, as Wrike makes sure of when somebody picks dates there.
    pub(crate) fn schedule(&self, when: When) -> Schedule {
        let days = self.catalog.calendar.days(false);
        match when {
            When::Never => Schedule::UNSCHEDULED,
            When::Point(day) => Schedule::Milestone {
                due: days.on_or_before(self.day(day)).to_datetime(calendar::DAY_END),
            },
            When::Span(first, length) => {
                let start = days.on_or_after(self.day(first));
                let due = days.on_or_before(self.day(first + length - 1)).max(start);
                self.planned(start, due, false)
            }
        }
    }

    /// Exactly these days, even if nobody works on them.
    pub(crate) fn planned(&self, start: Date, due: Date, work_on_weekends: bool) -> Schedule {
        let working = self.catalog.calendar.days(work_on_weekends).count(start, due);
        Schedule::Planned {
            start: start.to_datetime(calendar::DAY_START),
            due: due.to_datetime(calendar::DAY_END),
            duration: working * MINUTES_PER_DAY,
            work_on_weekends,
        }
    }

    /// Adds the rows with consecutive ids. Top-level rows go into `folder`, the others are pure
    /// subtasks.
    pub(crate) fn rows(&mut self, first: i64, folder: FolderId, rows: &[Row]) {
        let mut above: Vec<TaskId> = Vec::new();
        for (id, row) in (first..).map(TaskId).zip(rows) {
            above.truncate(row.depth);
            let parents: Vec<TaskId> = above.last().copied().into_iter().collect();
            let folders = if parents.is_empty() { vec![folder] } else { Vec::new() };
            above.push(id);
            self.row(id, row, folders, parents);
        }
    }

    fn row(&mut self, id: TaskId, row: &Row, folders: Vec<FolderId>, parents: Vec<TaskId>) {
        // Spread creation and change times over working hours without a random generator.
        let spread = i32::try_from(id.0 % 23).unwrap_or(0);
        let minute = i8::try_from(id.0 * 7 % 60).unwrap_or(0);
        let hour = 9 + i8::try_from(id.0 % 8).unwrap_or(0);
        let (first, last) = match row.when {
            When::Span(first, days) => (first, first + days - 1),
            When::Point(day) => (day - 30, day),
            When::Never => (-10, -3),
        };
        let created = self.past(first.min(0) - 12 - spread, hour, minute);
        let done = self.catalog.status_group(row.status) == StatusGroup::Completed;
        let completed = done.then(|| self.past(last, 16, minute));
        let updated = completed.unwrap_or_else(|| self.past(-1 - spread % 9, hour, minute));
        let task = Task {
            id,
            title: row.title.to_owned(),
            status: row.status,
            importance: Importance::Normal,
            schedule: self.schedule(row.when),
            assignees: row.who.to_vec(),
            folders,
            parents,
            rank: self.rank(),
            author: Some(row.who.first().copied().filter(|_| id.0 % 3 == 0).unwrap_or(RAVI)),
            created,
            updated: updated.max(created),
            completed,
            fields: BTreeMap::new(),
            item_type: None,
            attachment_count: 0,
            comment_count: 0,
            recurring: false,
            permalink: Some(permalink(id.0)),
            sync: SyncState::Synced,
        };
        self.records.insert(id, Record::new(task));
    }

    pub(crate) fn insert(&mut self, mut task: Task) {
        task.rank = self.rank();
        self.records.insert(task.id, Record::new(task));
    }

    /// Descending, with room between neighbors for manual moves.
    fn rank(&mut self) -> String {
        self.next_rank += 1;
        crate::rank::nth(self.next_rank)
    }

    /// Changes a record that was already added.
    pub(crate) fn with(&mut self, id: TaskId, change: impl FnOnce(&mut Record)) {
        let record = self.records.get_mut(&id);
        debug_assert!(record.is_some(), "{id:?} is not in the data set");
        if let Some(record) = record {
            change(record);
        }
    }

    pub(crate) fn field(&mut self, id: TaskId, field: FieldId, value: FieldValue) {
        self.with(id, |record| {
            record.task.fields.insert(field, value);
        });
    }

    pub(crate) fn describe(&mut self, id: TaskId, html: &str) {
        self.with(id, |record| record.description = html.to_owned());
    }

    pub(crate) fn link(&mut self, predecessor: TaskId, successor: TaskId) {
        self.link_as(predecessor, successor, LinkKind::FinishToStart, 0);
    }

    /// `lag` is in working days.
    pub(crate) fn link_as(
        &mut self,
        predecessor: TaskId,
        successor: TaskId,
        kind: LinkKind,
        lag: i64,
    ) {
        let id = LinkId(i64::try_from(self.links.len()).unwrap_or(0) + 1);
        self.links.push(Link { id, predecessor, successor, kind, lag: lag * MINUTES_PER_DAY });
    }

    pub(crate) fn comment(
        &mut self,
        task: TaskId,
        author: ContactId,
        created: Timestamp,
        markup: &str,
        reply_to: Option<CommentId>,
    ) -> CommentId {
        let id = CommentId(self.next_comment);
        self.next_comment += 1;
        let comment = Comment {
            id,
            author: Some(author),
            created,
            edited: false,
            markup: markup.to_owned(),
            reply_to,
            sync: SyncState::Synced,
        };
        self.with(task, |record| record.comments.push(comment));
        id
    }

    pub(crate) fn attach(
        &mut self,
        task: TaskId,
        name: &str,
        content_type: Option<&str>,
        size: Option<u64>,
        author: ContactId,
        created: Timestamp,
    ) -> AttachmentId {
        let id = AttachmentId(self.next_attachment);
        self.next_attachment += 1;
        let attachment = Attachment {
            id,
            name: name.to_owned(),
            content_type: content_type.map(str::to_owned),
            size,
            author: Some(author),
            created,
            version: 1,
            sync: SyncState::Synced,
        };
        self.with(task, |record| record.attachments.push(attachment));
        id
    }

    pub(crate) fn approval(
        &mut self,
        task: TaskId,
        title: &str,
        status: ApprovalStatus,
        due: Option<Date>,
        decisions: &[(ContactId, ApprovalStatus)],
    ) {
        let id = ApprovalId(self.next_approval);
        self.next_approval += 1;
        let approval =
            Approval { id, title: title.to_owned(), status, due, decisions: decisions.to_vec() };
        self.with(task, |record| record.approvals.push(approval));
    }

    pub(crate) fn seed(&mut self, seed: Seed) {
        self.seeds.push(seed);
    }

    pub(crate) fn finish(self) -> DataSet {
        let ago = SignedDuration::from_secs(8);
        let last_sync = self.now.timestamp().checked_sub(ago).unwrap_or(self.now.timestamp());
        let mut records: Vec<Record> = self.records.into_values().collect();
        for record in &mut records {
            if record.loaded {
                record.task.attachment_count = u32::try_from(record.attachments.len()).unwrap_or(0);
            }
            record.comments.sort_by_key(|comment| comment.created);
            record.count_comments();
        }
        DataSet { catalog: self.catalog, records, links: self.links, seeds: self.seeds, last_sync }
    }
}

/// `example.com` is reserved, so a click never opens somebody's real item.
pub(crate) fn permalink(id: i64) -> String {
    format!("https://example.com/open.htm?id={id}")
}
