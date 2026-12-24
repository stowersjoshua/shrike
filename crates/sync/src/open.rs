//! The parts of the open task that lists do not contain: links, comments, files and approvals.

use std::collections::BTreeMap;

use api::request::{CommentField, CommentQuery, Item};
use api::wire::{self, CommentType};
use api::{Id, Request};
use model::{CommentId, Scope, TaskId};
use store::{Entity, RequestNo, Store};

use crate::answers::Failure;
use crate::job::{Flight, Found, Job, Subject, Want, What};
use crate::{Engine, MINUTE, Ms, Priority, Result};

const PARTS: [What; 5] =
    [What::OpenTask, What::OpenLinks, What::OpenComments, What::OpenFiles, What::OpenApprovals];

/// How many comments are read by id at once.
const BATCH: usize = 100;
/// A single comment that fails this often stays as it is, so that the others are not held up.
const MOST_FAILURES: u32 = 3;
/// How long such a comment is not asked for again.
const REST: Ms = 10 * MINUTE;

#[derive(Debug, Default)]
pub(crate) struct Open {
    /// Lists of comments that lack some we know. Those are read by id before a list counts. An
    /// edit can ask about one task while the user looks at another, so there can be several.
    partial: BTreeMap<TaskId, Partial>,
    /// Comments that Wrike could not show, and until when we believe that.
    unreadable: BTreeMap<Id, Ms>,
}

#[derive(Debug)]
struct Partial {
    asked: RequestNo,
    comments: Vec<wire::Comment>,
    /// What is left to read, in batches, because one deleted comment spoils a whole batch.
    left: Vec<Vec<Id>>,
    unreadable: Vec<Id>,
}

fn is_reply(comment: &wire::Comment) -> bool {
    comment.root_comment_id.as_ref().is_some_and(|id| !id.is_empty())
}

pub(crate) fn comment_query() -> CommentQuery {
    CommentQuery {
        plain_text: None,
        types: vec![CommentType::Regular, CommentType::Email],
        fields: vec![CommentField::Type],
    }
}

impl Partial {
    /// Puts back a batch that was refused, so that the one that caused it is found.
    fn split(&mut self, batch: &[Id]) {
        if batch.len() > 1 {
            let (left, right) = batch.split_at(batch.len() / 2);
            self.left.extend([left.to_vec(), right.to_vec()]);
        }
    }
}

impl Engine {
    pub(crate) fn view_changed(&mut self, scope: Option<Scope>, task: Option<TaskId>) {
        if self.scope != scope {
            self.scope = scope;
            self.scans.view_changed();
        }
        if self.task != task {
            self.task = task;
            self.forget_done(&PARTS);
        }
    }

    pub(crate) fn want_open(&mut self, store: &Store, wants: &mut Vec<Want>) -> Result<()> {
        for (task, partial) in &self.open.partial {
            let is_open = self.task == Some(*task);
            let priority = if is_open { Priority::Visible } else { Priority::Normal };
            for ids in &partial.left {
                wants.push(Want { priority, job: Job::MissingComments(*task, ids.clone()) });
            }
        }
        for (task, threads) in &self.marks.threads {
            let is_open = self.task == Some(*task);
            let priority = if is_open { Priority::Normal } else { Priority::Background };
            wants.extend(threads.iter().map(|id| Want { priority, job: Job::Replies(*id) }));
        }
        let Some(task) = self.task else { return Ok(()) };
        if store.view().remote_id(Entity::Task(task))?.is_none() {
            // Wrike does not know it yet.
            return Ok(());
        }
        for (what, job) in [
            (What::OpenLinks, Job::LinksOf(task)),
            (What::OpenComments, Job::Comments(task)),
            (What::OpenFiles, Job::Files(task)),
            (What::OpenApprovals, Job::Approvals(task)),
        ] {
            let is_underway = what == What::OpenComments && self.open.partial.contains_key(&task);
            if !is_underway && self.is_due(what) {
                wants.push(Want { priority: Priority::Visible, job });
            }
        }
        Ok(())
    }

    /// The request for a part of a task, or for something that an edit asks about.
    pub(crate) fn part_request(&self, store: &Store, job: &Job) -> Result<Option<Request>> {
        let view = store.view();
        let task = |task: &TaskId| view.remote_id(Entity::Task(*task));
        let comment = |comment: &CommentId| view.remote_id(Entity::Comment(*comment));
        Ok(match job {
            Job::LinksOf(id) => {
                task(id)?.map(|id| Request::ListDependencies { of: Item::Task(id) })
            }
            Job::Comments(id) => task(id)?
                .map(|id| Request::ListComments { of: Item::Task(id), query: comment_query() }),
            Job::Files(id) => {
                task(id)?.map(|id| Request::ListAttachments { of: Item::Task(id), versions: false })
            }
            Job::Approvals(id) => task(id)?.map(|id| Request::ListApprovals { of: Item::Task(id) }),
            Job::Replies(id) => comment(id)?.map(|comment| Request::ListReplies { comment }),
            Job::Comment(id) => comment(id)?
                .map(|id| Request::GetComments { ids: vec![id], query: comment_query() }),
            Job::MissingComments(_, ids) => {
                Some(Request::GetComments { ids: ids.clone(), query: comment_query() })
            }
            _ => None,
        })
    }

    fn part_done(&mut self, task: TaskId, what: What) {
        if self.task == Some(task) {
            self.finish(what);
        }
    }

    pub(crate) fn links_of_answered(
        &mut self,
        store: &mut Store,
        flight: &Flight,
        task: TaskId,
        asked: RequestNo,
        links: Vec<wire::Dependency>,
    ) -> Result<()> {
        let remote = store.view().remote_id(Entity::Task(task))?;
        self.write(store, |_, tx| {
            tx.apply_links(&links, asked)?;
            let Some(id) = remote else { return Ok(()) };
            // What the list lacks is gone.
            let ids = links.iter().map(|link| link.id.clone()).collect();
            let row = wire::Task { id, dependency_ids: Some(ids), ..Default::default() };
            tx.apply_link_scan(&[row], asked)
        })?;
        self.part_done(task, What::OpenLinks);
        self.saw(Subject::LinksOf(task), flight.at, Found::Links(links));
        Ok(())
    }

    pub(crate) fn comments_answered(
        &mut self,
        store: &mut Store,
        flight: &Flight,
        task: TaskId,
        asked: RequestNo,
        comments: Vec<wire::Comment>,
    ) -> Result<()> {
        self.saw(Subject::Comments(task), flight.at, Found::Comments(comments.clone()));
        let view = store.view();
        let Some(detail) = view.detail(task)? else {
            // A deletion that waits hides the task, so nobody can tell which replies are missing.
            self.part_done(task, What::OpenComments);
            return Ok(());
        };
        let mut missing = Vec::new();
        for known in detail.comments {
            if let Some(id) = view.remote_id(Entity::Comment(known.id))?
                && comments.iter().all(|comment| comment.id != id)
            {
                missing.push(id);
            }
        }
        self.marks.replies_along |= comments.iter().any(is_reply);
        let now = self.now;
        self.open.unreadable.retain(|_, until| *until > now);
        let (unreadable, missing): (Vec<Id>, Vec<Id>) =
            missing.into_iter().partition(|id| self.open.unreadable.contains_key(id));
        let left = missing.chunks(BATCH).map(<[Id]>::to_vec).collect();
        self.open.partial.insert(task, Partial { asked, comments, left, unreadable });
        self.complete_comments(store, task)
    }

    pub(crate) fn missing_comments_answered(
        &mut self,
        store: &mut Store,
        task: TaskId,
        ids: &[Id],
        answer: Result<Vec<wire::Comment>, Failure>,
    ) -> Result<()> {
        let is_ill = self.is_wrike_ill();
        // A newer list may have taken the place of the one that this was asked for.
        let Some(partial) = self.open.partial.get_mut(&task) else { return Ok(()) };
        let Some(place) = partial.left.iter().position(|batch| batch == ids) else {
            return Ok(());
        };
        match answer {
            Ok(found) => {
                partial.left.remove(place);
                // A reply that the list did not have.
                self.marks.replies_along &= !found.iter().any(is_reply);
                if found.len() < ids.len() {
                    // They are dropped now. If a list still names one, it is news again.
                    self.walks.seen_comments.clear();
                }
                partial.comments.extend(found);
            }
            Err(Failure::Refused(_)) => {
                let batch = partial.left.remove(place);
                partial.split(&batch);
                if ids.len() == 1 {
                    self.walks.seen_comments.clear();
                }
            }
            Err(Failure::Unclear(message)) => {
                let job = Job::MissingComments(task, ids.to_vec());
                let failures = self.troubles.get(&job).map_or(0, |setback| setback.count) + 1;
                let is_enough = failures >= MOST_FAILURES;
                if !is_enough && (ids.len() == 1 || is_ill) {
                    self.set_back(&job, message);
                    return Ok(());
                }
                self.troubles.remove(&job);
                let batch = partial.left.remove(place);
                if let [id] = ids {
                    self.open.unreadable.insert(id.clone(), self.now + REST);
                    partial.unreadable.push(id.clone());
                } else {
                    partial.split(&batch);
                }
            }
            Err(Failure::NotSent | Failure::SlowDown | Failure::SignIn) => {}
        }
        self.complete_comments(store, task)
    }

    /// Takes in a list if everything about it is known.
    fn complete_comments(&mut self, store: &mut Store, task: TaskId) -> Result<()> {
        if !self.open.partial.get(&task).is_some_and(|partial| partial.left.is_empty()) {
            return Ok(());
        }
        let Some(partial) = self.open.partial.remove(&task) else { return Ok(()) };
        let Partial { asked, comments, unreadable, .. } = partial;
        let is_first = store.view().detail(task)?.is_some_and(|detail| !detail.complete);
        self.write(store, |engine, tx| {
            tx.apply_task_comments_but(task, &comments, &unreadable, asked)?;
            if is_first && !engine.marks.replies_along {
                // Noted together with the list, so that they are asked for whatever happens now.
                let detail = tx.view()?.detail(task)?;
                let all = detail.into_iter().flat_map(|detail| detail.comments);
                let threads = all.filter(|comment| comment.reply_to.is_none());
                let threads = threads.map(|comment| comment.id).collect();
                engine.marks.threads.insert(task, threads);
            }
            Ok(())
        })?;
        self.part_done(task, What::OpenComments);
        Ok(())
    }

    /// There is nothing more to ask about the replies to a comment.
    pub(crate) fn thread_done(&mut self, comment: CommentId) {
        self.marks.threads.retain(|_, threads| {
            threads.remove(&comment);
            !threads.is_empty()
        });
    }

    pub(crate) fn replies_answered(
        &mut self,
        store: &mut Store,
        flight: &Flight,
        thread: CommentId,
        asked: RequestNo,
        comments: Vec<wire::Comment>,
    ) -> Result<()> {
        self.thread_done(thread);
        self.write(store, |_, tx| tx.apply_comments(&comments, asked))?;
        self.saw(Subject::Replies(thread), flight.at, Found::Comments(comments));
        Ok(())
    }

    /// One comment that an edit asks about.
    pub(crate) fn comment_answered(
        &mut self,
        store: &mut Store,
        flight: &Flight,
        comment: CommentId,
        asked: RequestNo,
        found: &[wire::Comment],
    ) -> Result<()> {
        self.write(store, |_, tx| tx.apply_comments(found, asked))?;
        let found = if found.is_empty() { Found::Gone } else { Found::Stored };
        self.saw(Subject::Comment(comment), flight.at, found);
        Ok(())
    }

    pub(crate) fn files_answered(
        &mut self,
        store: &mut Store,
        flight: &Flight,
        task: TaskId,
        asked: RequestNo,
        files: Vec<wire::Attachment>,
    ) -> Result<()> {
        self.write(store, |_, tx| tx.apply_task_attachments(task, &files, asked))?;
        self.part_done(task, What::OpenFiles);
        self.saw(Subject::Files(task), flight.at, Found::Files(files));
        Ok(())
    }

    /// Wrike does not answer about a part of a task. The task itself is checked elsewhere.
    pub(crate) fn part_refused(&mut self, flight: &Flight) {
        let (subject, what) = match flight.job {
            Job::LinksOf(task) => (Some(Subject::LinksOf(task)), Some((task, What::OpenLinks))),
            Job::Comments(task) => {
                (Some(Subject::Comments(task)), Some((task, What::OpenComments)))
            }
            Job::Files(task) => (Some(Subject::Files(task)), Some((task, What::OpenFiles))),
            Job::Approvals(task) => (None, Some((task, What::OpenApprovals))),
            Job::Comment(comment) => (Some(Subject::Comment(comment)), None),
            Job::Replies(comment) => {
                self.thread_done(comment);
                (Some(Subject::Replies(comment)), None)
            }
            _ => (None, None),
        };
        if let Some(subject) = subject {
            self.saw(subject, flight.at, Found::Gone);
        }
        if let Some((task, what)) = what {
            self.part_done(task, what);
        }
    }

    pub(crate) fn approvals_answered(
        &mut self,
        store: &mut Store,
        task: TaskId,
        approvals: &[wire::Approval],
    ) -> Result<()> {
        self.write(store, |_, tx| tx.apply_task_approvals(task, approvals))?;
        self.part_done(task, What::OpenApprovals);
        Ok(())
    }
}
