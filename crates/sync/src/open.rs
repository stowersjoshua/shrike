//! The parts of the open task that lists do not contain: links, comments, files and approvals.

use std::collections::BTreeSet;

use api::request::{CommentField, CommentQuery, Item};
use api::wire::{self, CommentType};
use api::{Id, Request};
use model::{CommentId, Scope, TaskId};
use store::{Entity, RequestNo, Store};

use crate::answers::Failure;
use crate::job::{Flight, Found, Job, Subject, Want, What};
use crate::{Engine, Priority, Result};

const PARTS: [What; 5] =
    [What::OpenTask, What::OpenLinks, What::OpenComments, What::OpenFiles, What::OpenApprovals];

#[derive(Debug, Default)]
pub(crate) struct Open {
    /// A list of comments that lacks some we know. They are read by id before it counts.
    partial: Option<Partial>,
    /// Comments of the open task whose replies are not loaded yet.
    threads: BTreeSet<CommentId>,
}

#[derive(Debug)]
struct Partial {
    task: TaskId,
    asked: RequestNo,
    comments: Vec<wire::Comment>,
    /// What is left to read, in batches, because one deleted comment spoils a whole batch.
    left: Vec<Vec<Id>>,
}

pub(crate) fn comment_query() -> CommentQuery {
    CommentQuery {
        plain_text: None,
        types: vec![CommentType::Regular, CommentType::Email],
        fields: vec![CommentField::Type],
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
            self.open.threads.clear();
        }
    }

    pub(crate) fn want_open(&mut self, store: &Store, wants: &mut Vec<Want>) -> Result<()> {
        if let Some(partial) = &self.open.partial {
            wants.push(Want {
                priority: Priority::Visible,
                job: Job::MissingComments(partial.task),
            });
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
            let is_underway = what == What::OpenComments && self.open.partial.is_some();
            if !is_underway && self.is_due(what) {
                wants.push(Want { priority: Priority::Visible, job });
            }
        }
        for thread in &self.open.threads {
            wants.push(Want { priority: Priority::Normal, job: Job::Replies(*thread) });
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
            Job::MissingComments(_) => {
                let ids = self.open.partial.as_ref().and_then(|partial| partial.left.last());
                ids.map(|ids| Request::GetComments { ids: ids.clone(), query: comment_query() })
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
        let mut missing = Vec::new();
        for known in view.detail(task)?.into_iter().flat_map(|detail| detail.comments) {
            if let Some(id) = view.remote_id(Entity::Comment(known.id))?
                && comments.iter().all(|comment| comment.id != id)
            {
                missing.push(id);
            }
        }
        let left = if missing.is_empty() { Vec::new() } else { vec![missing] };
        self.open.partial = Some(Partial { task, asked, comments, left });
        self.complete_comments(store)
    }

    pub(crate) fn missing_comments_answered(
        &mut self,
        store: &mut Store,
        answer: Result<Vec<wire::Comment>, Failure>,
    ) -> Result<()> {
        let Some(partial) = &mut self.open.partial else { return Ok(()) };
        match answer {
            Ok(found) => {
                partial.left.pop();
                if found.iter().any(|c| c.root_comment_id.as_ref().is_some_and(|id| !id.is_empty()))
                {
                    self.marks.replies_apart = true;
                }
                partial.comments.extend(found);
            }
            Err(Failure::Refused(_)) => {
                let batch = partial.left.pop().unwrap_or_default();
                if batch.len() > 1 {
                    let (left, right) = batch.split_at(batch.len() / 2);
                    partial.left.extend([left.to_vec(), right.to_vec()]);
                }
            }
            Err(Failure::Unclear(message)) => {
                let job = Job::MissingComments(partial.task);
                self.set_back(&job, message);
            }
            Err(Failure::NotSent | Failure::SlowDown | Failure::SignIn) => {}
        }
        self.complete_comments(store)
    }

    fn complete_comments(&mut self, store: &mut Store) -> Result<()> {
        let Some(partial) = self.open.partial.take_if(|partial| partial.left.is_empty()) else {
            return Ok(());
        };
        let Partial { task, asked, comments, .. } = partial;
        let is_first = store.view().detail(task)?.is_some_and(|detail| !detail.complete);
        self.write(store, |_, tx| tx.apply_task_comments(task, &comments, asked))?;
        self.part_done(task, What::OpenComments);
        if self.marks.replies_apart && is_first && self.task == Some(task) {
            let detail = store.view().detail(task)?;
            let threads = detail.iter().flat_map(|detail| &detail.comments);
            self.open.threads.extend(threads.filter(|c| c.reply_to.is_none()).map(|c| c.id));
        }
        Ok(())
    }

    pub(crate) fn replies_answered(
        &mut self,
        store: &mut Store,
        flight: &Flight,
        thread: CommentId,
        asked: RequestNo,
        comments: Vec<wire::Comment>,
    ) -> Result<()> {
        self.open.threads.remove(&thread);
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
                self.open.threads.remove(&comment);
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
