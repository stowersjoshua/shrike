//! Lists that are read page by page: the first load, changed and deleted tasks, new comments.
//!
//! Wrike's page tokens are offsets into a list that keeps changing, so rows can be skipped. These
//! walks move along `updatedDate` instead and use a token only when one second holds more than a
//! page.

use std::collections::{BTreeMap, BTreeSet};

use api::request::{
    CommentField, FolderQuery, MAX_PAGE_SIZE, RecentCommentQuery, SortOrder,
    TaskListField as Field, TaskQuery, TaskScope, TaskSort,
};
use api::wire::{self, CommentType};
use api::{Id, InstantRange, Page, Request};
use jiff::{SignedDuration, Timestamp};
use store::{RequestNo, Store};

use crate::job::{Job, Want, What};
use crate::take::From;
use crate::{Activity, Engine, Ms, Priority, Result};

/// Every check looks back this far, because Wrike counts whole seconds and lists can lag behind.
const OVERLAP: SignedDuration = SignedDuration::from_secs(120);
const WEEK: SignedDuration = SignedDuration::from_hours(7 * 24);
const ONE_SECOND: SignedDuration = SignedDuration::from_secs(1);
/// Wrike returns no more comments at once, and has no pages for them.
const MOST_COMMENTS: usize = 1000;

/// What the store needs to show a task. Descriptions are loaded separately.
const LIST_FIELDS: [Field; 11] = [
    Field::AuthorIds,
    Field::ResponsibleIds,
    Field::FollowerIds,
    Field::ParentIds,
    Field::SuperTaskIds,
    Field::DependencyIds,
    Field::CustomFields,
    Field::CustomItemTypeId,
    Field::Metadata,
    Field::AttachmentCount,
    Field::Recurrent,
];

#[derive(Debug, Default)]
pub(crate) struct Walks {
    first_token: Option<String>,
    texts_token: Option<String>,
    /// How often the page with descriptions was doubled, see [`Engine::take_descent`].
    texts_doubled: u32,
    changes: Option<Round>,
    bin: Option<Round>,
    comments: Option<Window>,
    /// Rows of the last checks. They come again because of the overlap, and are not new.
    pub seen: BTreeMap<Id, wire::Task>,
    pub seen_comments: BTreeMap<Id, wire::Comment>,
}

/// One check for changes, oldest first.
#[derive(Clone, Debug)]
struct Round {
    since: Option<Timestamp>,
    token: Option<String>,
    /// When its first request left.
    began: Ms,
}

/// Comments of a week, read from the newest to the oldest.
#[derive(Clone, Copy, Debug)]
struct Window {
    start: Timestamp,
    end: Timestamp,
    /// The end of the whole window, when only an older part of it is left to read.
    whole: Timestamp,
    newest: Option<Timestamp>,
    /// When its first request left.
    began: Ms,
}

pub(crate) fn earlier(at: Timestamp, by: SignedDuration) -> Timestamp {
    at.checked_sub(by).unwrap_or(Timestamp::MIN)
}

pub(crate) fn later(at: Timestamp, by: SignedDuration) -> Timestamp {
    at.checked_add(by).unwrap_or(Timestamp::MAX)
}

pub(crate) fn list_fields(with_text: bool) -> Vec<Field> {
    let text = with_text.then_some(Field::Description);
    LIST_FIELDS.into_iter().chain(text).collect()
}

fn newest(tasks: &[wire::Task]) -> Option<Timestamp> {
    tasks.iter().filter_map(|task| task.updated_date).max()
}

impl Engine {
    /// Everything that is read without being asked for by an edit or the screen.
    pub(crate) fn want_pull(&mut self, store: &Store, wants: &mut Vec<Want>) -> Result<()> {
        let view = store.view();
        self.want_reference(wants);
        if !self.marks.named {
            // Without names and folders, tasks cannot be shown properly.
            self.want_viewed_scan(&view, wants)?;
            return Ok(());
        }
        let folders_known = self.marks.folders.is_some();
        if self.is_due(What::AllFolders) || self.folders.is_walking() {
            let priority = if folders_known { Priority::Background } else { Priority::Normal };
            wants.push(Want { priority, job: Job::AllFolders });
        }
        self.want_viewed_scan(&view, wants)?;
        if !folders_known {
            return Ok(());
        }
        if !self.marks.first.done {
            wants.push(Want { priority: Priority::Normal, job: Job::First });
            return Ok(());
        }
        let looking = self.activity == Activity::Active;
        let changes = if looking { Priority::Visible } else { Priority::Normal };
        for (what, job, priority, underway) in [
            (What::Changes, Job::Changes, changes, self.walks.changes.is_some()),
            (What::Bin, Job::Bin, changes, self.walks.bin.is_some()),
            (What::Folders, Job::Folders, Priority::Normal, self.folders.is_checking()),
            (
                What::RecentComments,
                Job::RecentComments,
                Priority::Normal,
                self.walks.comments.is_some(),
            ),
            (What::LastWeek, Job::LastWeek, Priority::Background, false),
        ] {
            let is_known = match what {
                What::Bin => self.marks.recycle_bin.is_some(),
                What::RecentComments => self.marks.comments.is_some(),
                _ => true,
            };
            if is_known && (underway || self.is_due(what)) {
                wants.push(Want { priority, job });
            }
        }
        self.want_scans(&view, wants)?;
        if !self.marks.texts.done {
            wants.push(Want { priority: Priority::Background, job: Job::Texts });
        }
        Ok(())
    }

    fn task_page(&self, scope: TaskScope, query: TaskQuery) -> Request {
        let page_size = query.page_size.or(Some(self.options.page_size));
        Request::ListTasks { scope, query: TaskQuery { sub_tasks: true, page_size, ..query } }
    }

    fn text_page_size(&self) -> u32 {
        let doubled = 1_u32.checked_shl(self.walks.texts_doubled).unwrap_or(u32::MAX);
        self.options.text_page_size.saturating_mul(doubled).min(MAX_PAGE_SIZE)
    }

    pub(crate) fn descent_request(&self, with_text: bool) -> Request {
        let (walk, token) = if with_text {
            (&self.marks.texts, &self.walks.texts_token)
        } else {
            (&self.marks.first, &self.walks.first_token)
        };
        let query = TaskQuery {
            updated_date: walk.until.map(|end| InstantRange { start: None, end: Some(end) }),
            sort_field: Some(TaskSort::UpdatedDate),
            sort_order: Some(SortOrder::Descending),
            page_size: with_text.then(|| self.text_page_size()),
            next_page_token: token.clone(),
            fields: list_fields(with_text),
            ..Default::default()
        };
        self.task_page(TaskScope::Account, query)
    }

    pub(crate) fn take_descent(
        &mut self,
        store: &mut Store,
        page: Page<wire::Task>,
        with_text: bool,
        asked: RequestNo,
    ) -> Result<()> {
        let newest = newest(&page.items);
        let oldest = page.items.iter().filter_map(|task| task.updated_date).min();
        let walk = if with_text { &mut self.marks.texts } else { &mut self.marks.first };
        let was = walk.until;
        walk.count += u32::try_from(page.items.len()).unwrap_or(u32::MAX);
        // The rest of this second may be on the next page.
        walk.until = oldest.map(|at| later(at, ONE_SECOND)).or(was);
        walk.done = page.next_page_token.is_none();
        let is_stuck = walk.until == was;
        let token = page.next_page_token.filter(|_| is_stuck);
        if with_text {
            // The whole page is from one second. A token is a place in the list, so when a task
            // changes and leaves this second, the next page would skip another one, and nothing
            // else ever asks for its description. A larger page of the same time has no gap.
            let is_largest = self.text_page_size() >= MAX_PAGE_SIZE;
            self.walks.texts_token = token.filter(|_| is_largest);
            self.walks.texts_doubled = if is_stuck { self.walks.texts_doubled + 1 } else { 0 };
        } else {
            self.walks.first_token = token;
            if was.is_none() {
                // Everything that changes from now on is newer than the first row.
                self.marks.changes = newest;
                self.marks.bin = newest;
            }
        }
        self.write(store, |engine, tx| engine.take_tasks(tx, &page.items, asked, From::Load))
    }

    pub(crate) fn changes_request(&mut self, bin: bool) -> Option<Request> {
        let (round, cursor) = if bin {
            (&mut self.walks.bin, self.marks.bin)
        } else {
            (&mut self.walks.changes, self.marks.changes)
        };
        let since = cursor.map(|at| earlier(at, OVERLAP));
        let start = Round { since, token: None, began: self.now };
        let round = round.get_or_insert(start).clone();
        let scope = match (&self.marks.recycle_bin, bin) {
            (Some(id), true) => TaskScope::Folder { id: id.clone(), descendants: true },
            (None, true) => return None,
            (_, false) => TaskScope::Account,
        };
        let query = TaskQuery {
            updated_date: round.since.map(InstantRange::since),
            sort_field: Some(TaskSort::UpdatedDate),
            sort_order: Some(SortOrder::Ascending),
            next_page_token: round.token,
            fields: list_fields(true),
            ..Default::default()
        };
        Some(self.task_page(scope, query))
    }

    pub(crate) fn take_changes(
        &mut self,
        store: &mut Store,
        page: Page<wire::Task>,
        bin: bool,
        asked: RequestNo,
    ) -> Result<()> {
        let (round, cursor) = if bin {
            (&mut self.walks.bin, &mut self.marks.bin)
        } else {
            (&mut self.walks.changes, &mut self.marks.changes)
        };
        let last = newest(&page.items);
        *cursor = (*cursor).max(last);
        let Some(Round { since, began, .. }) = round.take() else { return Ok(()) };
        let more = page.next_page_token.map(|token| match last {
            Some(last) if Some(last) != since => Round { since: Some(last), token: None, began },
            _ => Round { since, token: Some(token), began },
        });
        let is_done = more.is_none();
        *round = more;

        let seen = &mut self.walks.seen;
        let mut news = page.items;
        news.retain(|task| seen.get(&task.id) != Some(task));
        if !news.is_empty() {
            seen.extend(news.iter().map(|task| (task.id.clone(), task.clone())));
            let from = if bin { From::Bin } else { From::Changes };
            self.write(store, |engine, tx| engine.take_tasks(tx, &news, asked, from))?;
        }
        if is_done {
            self.finish_round(if bin { What::Bin } else { What::Changes }, began);
            let oldest = self.marks.changes.min(self.marks.bin);
            let needed = oldest.map(|at| earlier(at, OVERLAP));
            self.walks.seen.retain(|_, task| task.updated_date >= needed);
        }
        Ok(())
    }

    /// A walk that Wrike refuses starts again. Usually its token is too old.
    pub(crate) fn restart_walk(&mut self, job: &Job) {
        match job {
            Job::First => self.walks.first_token = None,
            Job::Texts => self.walks.texts_token = None,
            Job::Changes => self.walks.changes = None,
            Job::Bin => self.walks.bin = None,
            Job::RecentComments => self.walks.comments = None,
            Job::Folders => self.folders.restart(false),
            Job::AllFolders => self.folders.restart(true),
            Job::CreatedFolder(edit) => self.folders.forget_search(*edit),
            _ => {}
        }
    }

    pub(crate) fn comments_request(&mut self) -> Option<Request> {
        let window = match self.walks.comments {
            Some(window) => window,
            None => {
                let mut from = self.marks.comments?;
                if from <= long_ago() {
                    // Nothing in this account had a time when the walk began.
                    from = from.max(earlier(self.marks.wrike_time()?, WEEK));
                }
                let start = earlier(from, OVERLAP);
                let end = later(start, WEEK);
                Window { start, end, whole: end, newest: None, began: self.now }
            }
        };
        self.walks.comments = Some(window);
        let range = InstantRange::between(window.start, window.end);
        Some(recent_comments(Some(range)))
    }

    pub(crate) fn take_recent_comments(
        &mut self,
        store: &mut Store,
        comments: &[wire::Comment],
        asked: RequestNo,
    ) -> Result<()> {
        let Some(mut window) = self.walks.comments.take() else { return Ok(()) };
        let times = || comments.iter().filter_map(|comment| comment.created_date);
        window.newest = window.newest.max(times().max());
        let rest = times().min().map(|oldest| later(oldest, ONE_SECOND));
        if let Some(rest) = rest.filter(|end| comments.len() >= MOST_COMMENTS && *end < window.end)
        {
            window.end = rest;
            self.walks.comments = Some(window);
        } else {
            // A window that lies in the past is finished for good. Our own clock may be wrong, so
            // only what Wrike has said counts. The day is for lists that lag behind.
            let day = SignedDuration::from_hours(24);
            let is_past =
                self.marks.wrike_time().is_some_and(|now| window.whole < earlier(now, day));
            let reached = if is_past { Some(window.whole) } else { window.newest };
            self.marks.comments = self.marks.comments.max(reached);
            if !is_past {
                self.finish_round(What::RecentComments, window.began);
            }
        }
        self.apply_comments(store, comments, asked)
    }

    pub(crate) fn take_last_week(
        &mut self,
        store: &mut Store,
        comments: &[wire::Comment],
        asked: RequestNo,
        left: Ms,
    ) -> Result<()> {
        let newest = comments.iter().filter_map(|comment| comment.created_date).max();
        self.marks.newest_comment = self.marks.newest_comment.max(newest);
        if self.marks.comments.is_none() {
            self.marks.comments = newest.or(self.marks.wrike_time()).or_else(|| Some(long_ago()));
        }
        self.finish_round(What::LastWeek, left);
        self.apply_comments(store, comments, asked)?;
        // This is all that a check can return again.
        let ids: BTreeSet<&Id> = comments.iter().map(|comment| &comment.id).collect();
        self.walks.seen_comments.retain(|id, _| ids.contains(id));
        Ok(())
    }

    fn apply_comments(
        &mut self,
        store: &mut Store,
        comments: &[wire::Comment],
        asked: RequestNo,
    ) -> Result<()> {
        let view = store.view();
        let mut news = Vec::new();
        for comment in comments {
            // The store skips comments of tasks that it does not have yet. They come again.
            let task = comment.task_id.as_ref().map(|id| view.task_by_remote(id)).transpose()?;
            if task.flatten().is_some()
                && self.walks.seen_comments.get(&comment.id) != Some(comment)
            {
                self.walks.seen_comments.insert(comment.id.clone(), comment.clone());
                news.push(comment.clone());
            }
        }
        if news.is_empty() {
            return Ok(());
        }
        self.write(store, |_, tx| tx.apply_comments(&news, asked))
    }
}

pub(crate) fn recent_comments(created_date: Option<InstantRange>) -> Request {
    Request::ListRecentComments(RecentCommentQuery {
        created_date,
        types: vec![CommentType::Regular, CommentType::Email],
        limit: Some(1000),
        fields: vec![CommentField::Type],
        ..Default::default()
    })
}

/// Folders changed since then, in pages. With a date long ago this is every folder, also the
/// deleted ones.
pub(crate) fn folder_query(since: Timestamp, token: Option<String>, size: u32) -> FolderQuery {
    use api::request::FolderListField::{CustomColumnIds, CustomItemTypeId, Metadata, Space};
    FolderQuery {
        updated_date: Some(InstantRange::since(since)),
        page_size: Some(size),
        next_page_token: token,
        fields: vec![CustomColumnIds, CustomItemTypeId, Space, Metadata],
        ..Default::default()
    }
}

/// Before the first folder of any account.
pub(crate) fn long_ago() -> Timestamp {
    // The year 2000.
    Timestamp::from_second(946_684_800).unwrap_or(Timestamp::UNIX_EPOCH)
}
