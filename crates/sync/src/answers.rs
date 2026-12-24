//! From jobs to requests, and from answers to what they mean for the job.

use api::request::{MetadataFilter, TaskQuery, TaskScope};
use api::{ErrorCode, NetError, Reply, Request};
use model::EditId;
use store::{MARK_KEY, RequestNo, Store};

use crate::folder_looks::{folder_request, inside_request};
use crate::job::{Flight, Found, Job, Subject};
use crate::reads::tasks_request;
use crate::reference::me_request;
use crate::take::From;
use crate::walk::{list_fields, recent_comments};
use crate::{Engine, Ms, Result};

/// Requests in a row without an answer after which there is probably no network.
const MANY_DOUBTS: u32 = 3;

/// Why a request brought nothing.
#[derive(Clone, Debug)]
pub(crate) enum Failure {
    /// It never left.
    NotSent,
    /// Wrike wants us to slow down, and did nothing.
    SlowDown,
    /// The token is not valid.
    SignIn,
    /// Wrike will not do this, and says why.
    Refused(String),
    /// Nobody knows whether it had an effect. Holds what Wrike said, if anything.
    Unclear(Option<String>),
}

impl Failure {
    fn of(error: &NetError) -> Self {
        match error {
            NetError::NotSent { .. } => Self::NotSent,
            NetError::Invalid { reason } => Self::Refused(reason.clone()),
            NetError::Ambiguous { .. } => Self::Unclear(None),
            NetError::Status { code: 429, .. } => Self::SlowDown,
            NetError::Status { code: 401, error: Some(_), .. } => Self::SignIn,
            NetError::Status { code: 400..500, error: Some(kind), description, .. }
                if !matches!(kind, ErrorCode::MethodNotFound) =>
            {
                let reason = if description.is_empty() { kind.as_str() } else { description };
                Self::Refused(reason.to_owned())
            }
            // Without Wrike's own words, something in between answered.
            NetError::Status { code, description, .. } => {
                let reason = if description.is_empty() {
                    format!("error {code}")
                } else {
                    description.clone()
                };
                Self::Unclear(Some(reason))
            }
        }
    }
}

impl Engine {
    pub(crate) fn request_for(&mut self, store: &Store, job: &Job) -> Result<Option<Request>> {
        self.batch_leaves(job);
        Ok(Some(match job {
            Job::Write(_) => return Ok(None),
            Job::Tasks(ids) => tasks_request(ids),
            Job::Links(ids) => Request::GetDependencies { ids: ids.clone() },
            Job::LinksOf(_)
            | Job::Comments(_)
            | Job::Replies(_)
            | Job::Comment(_)
            | Job::MissingComments(..)
            | Job::Files(_)
            | Job::Approvals(_) => {
                let request = self.part_request(store, job)?;
                if let (Job::Replies(comment), None) = (job, &request) {
                    // The comment is gone.
                    self.thread_done(*comment);
                }
                return Ok(request);
            }
            Job::Created(edit, bin) => return self.created_request(store, *edit, *bin),
            Job::CreatedFolders => self.search_request(),
            Job::OneFolder(folder) => return folder_request(store, *folder),
            Job::Inside(folder) => return inside_request(store, *folder),
            Job::First => self.descent_request(false),
            Job::Texts => self.descent_request(true),
            Job::Changes => return Ok(self.changes_request(false)),
            Job::Bin => return Ok(self.changes_request(true)),
            Job::Folders => self.folders_request(false),
            Job::AllFolders => self.folders_request(true),
            Job::RecentComments => return Ok(self.comments_request()),
            Job::LastWeek => recent_comments(None),
            Job::Scan(folder) => self.scan_request(folder),
            Job::Reference(item) => self.reference_request(item),
            Job::Ping => me_request(),
        }))
    }

    fn created_request(&self, store: &Store, edit: EditId, bin: bool) -> Result<Option<Request>> {
        let mark = store.view().intent(edit)?.mark;
        let scope = match (&self.marks.recycle_bin, bin) {
            (Some(id), true) => TaskScope::Folder { id: id.clone(), descendants: true },
            (None, true) => return Ok(None),
            (_, false) => TaskScope::Account,
        };
        let query = TaskQuery {
            metadata: Some(MetadataFilter { key: MARK_KEY.into(), value: Some(mark) }),
            sub_tasks: true,
            page_size: Some(10),
            fields: list_fields(true),
            ..Default::default()
        };
        Ok(Some(Request::ListTasks { scope, query }))
    }

    /// What an answer says about the connection as a whole.
    fn note_health(&mut self, flight: &Flight, result: &Result<Reply, NetError>) {
        // Several requests can meet the same problem, and that counts once.
        let is_news = flight.at >= self.network.good_at;
        match result {
            Err(NetError::NotSent { .. }) => {
                if is_news && (!self.network.offline || flight.job == Job::Ping) {
                    self.lost_network();
                }
            }
            Err(NetError::Ambiguous { .. }) => {
                self.network.doubts += 1;
                let many = self.network.doubts >= MANY_DOUBTS && !self.network.offline;
                if is_news && (many || flight.job == Job::Ping) {
                    self.lost_network();
                }
            }
            Err(NetError::Invalid { .. }) => {}
            Ok(_) | Err(NetError::Status { .. }) => {
                self.network.offline = false;
                self.network.failures = 0;
                self.network.doubts = 0;
                self.network.good_at = self.network.good_at.max(flight.at);
            }
        }
        match result {
            Ok(_) => {
                self.network.unclear = 0;
                self.network.well_at = self.now;
                self.budget.went_well();
            }
            Err(NetError::Status { code: 429, retry_after, .. }) => {
                let wait = retry_after.and_then(|wait| Ms::try_from(wait.as_millis()).ok());
                self.budget.slow_down(flight.at, wait, &mut self.rng);
            }
            Err(NetError::Status { code: 401, error: Some(_), .. }) => {
                // A late answer says nothing about a newer token.
                self.signed_out |= flight.sign_ins == self.sign_ins;
            }
            Err(_) => {}
        }
    }

    pub(crate) fn answered(
        &mut self,
        store: &mut Store,
        no: RequestNo,
        flight: &Flight,
        result: Result<Reply, NetError>,
    ) -> Result<()> {
        self.note_health(flight, &result);
        let answer = result.map_err(|error| Failure::of(&error));
        if matches!(answer, Err(Failure::Unclear(_))) {
            self.network.unclear += 1;
        } else {
            self.troubles.remove(&flight.job.key());
            if flight.job == Job::CreatedFolders {
                self.search_went_well();
            }
        }
        let odd = || Failure::Unclear(Some("an answer of another kind".into()));
        match &flight.job {
            Job::Write(edits) => return self.wrote(store, flight, (edits, no), answer),
            Job::Tasks(ids) => {
                let answer = answer.and_then(|reply| match reply {
                    Reply::Tasks(page) => Ok(page.items),
                    _ => Err(odd()),
                });
                return self.tasks_answered(store, flight, ids, no, answer);
            }
            Job::Links(ids) => {
                let answer = answer.and_then(|reply| match reply {
                    Reply::Dependencies(links) => Ok(links),
                    _ => Err(odd()),
                });
                return self.links_answered(store, flight, ids, no, answer);
            }
            Job::MissingComments(task, ids) => {
                let answer = answer.and_then(|reply| match reply {
                    Reply::Comments(comments) => Ok(comments),
                    _ => Err(odd()),
                });
                return self.missing_comments_answered(store, *task, ids, answer);
            }
            Job::Ping => return Ok(()),
            _ => {}
        }
        let failure = match answer {
            Ok(reply) => match self.take(store, no, flight, reply)? {
                true => return Ok(()),
                false => odd(),
            },
            Err(failure) => failure,
        };
        match failure {
            Failure::NotSent | Failure::SlowDown | Failure::SignIn => {}
            Failure::Unclear(message) => {
                self.set_back(&flight.job, message);
                if let Job::Scan(folder) = &flight.job {
                    self.scan_failed(&store.view(), folder)?;
                }
            }
            Failure::Refused(message) => self.refused(store, no, flight, message)?,
        }
        Ok(())
    }

    /// Takes in a list. Returns false if it is not what the job asked for.
    fn take(
        &mut self,
        store: &mut Store,
        no: RequestNo,
        flight: &Flight,
        reply: Reply,
    ) -> Result<bool> {
        match (&flight.job, reply) {
            (Job::First, Reply::Tasks(page)) => self.take_descent(store, page, false, no)?,
            (Job::Texts, Reply::Tasks(page)) => self.take_descent(store, page, true, no)?,
            (Job::Changes, Reply::Tasks(page)) => self.take_changes(store, page, false, no)?,
            (Job::Bin, Reply::Tasks(page)) => self.take_changes(store, page, true, no)?,
            (Job::Scan(folder), Reply::Tasks(page)) => self.take_scan(store, folder, page, no)?,
            (Job::Created(edit, bin), Reply::Tasks(page)) => {
                if page.items.is_empty() {
                    self.not_created(*edit, *bin, flight.at);
                } else {
                    // The store recognizes the mark and settles the edit.
                    self.write(store, |engine, tx| {
                        engine.take_tasks(tx, &page.items, no, From::Changes)
                    })?;
                }
            }
            (Job::Folders, Reply::Folders(page)) => {
                self.take_changed_folders(store, page, (flight.at, no))?;
            }
            (Job::AllFolders, Reply::Folders(page)) => {
                self.take_all_folders(store, page, (flight.at, no))?;
            }
            (Job::CreatedFolders, Reply::Folders(page)) => {
                self.take_search(store, page, (flight.at, no))?;
            }
            (Job::OneFolder(id), Reply::Folders(page)) => {
                self.take_one_folder(store, *id, page.items, (flight.at, no))?;
            }
            (Job::Inside(folder), Reply::Tasks(page)) => {
                self.take_inside(store, *folder, page.items, flight.at)?;
            }
            (Job::RecentComments, Reply::Comments(comments)) => {
                self.take_recent_comments(store, &comments, no)?;
            }
            (Job::LastWeek, Reply::Comments(comments)) => {
                self.take_last_week(store, &comments, no, flight.at)?;
            }
            (Job::Reference(item), reply) => return self.take_reference(store, item, reply),
            (Job::LinksOf(task), Reply::Dependencies(links)) => {
                self.links_of_answered(store, flight, *task, no, links)?;
            }
            (Job::Comments(task), Reply::Comments(comments)) => {
                self.comments_answered(store, flight, *task, no, comments)?;
            }
            (Job::Replies(thread), Reply::Comments(comments)) => {
                self.replies_answered(store, flight, *thread, no, comments)?;
            }
            (Job::Comment(comment), Reply::Comments(comments)) => {
                self.comment_answered(store, flight, *comment, no, &comments)?;
            }
            (Job::Files(task), Reply::Attachments(files)) => {
                self.files_answered(store, flight, *task, no, files)?;
            }
            (Job::Approvals(task), Reply::Approvals(page)) => {
                self.approvals_answered(store, *task, &page.items)?;
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// Wrike will not answer this question.
    fn refused(
        &mut self,
        store: &mut Store,
        no: RequestNo,
        flight: &Flight,
        message: String,
    ) -> Result<()> {
        match &flight.job {
            Job::Reference(item) => self.reference_done(item),
            Job::OneFolder(folder) => self.folder_missing(store, *folder, flight, no, message)?,
            Job::Inside(folder) => {
                *self.folders.refusals.entry(*folder).or_default() += 1;
                self.saw(Subject::Inside(*folder), flight.at, Found::Gone);
            }
            Job::CreatedFolders if self.folders.skip_unreadable() => {}
            Job::Scan(folder) => self.scan_refused(&store.view(), folder)?,
            Job::Created(edit, true) => self.not_created(*edit, true, flight.at),
            Job::LinksOf(_)
            | Job::Comments(_)
            | Job::Comment(_)
            | Job::Replies(_)
            | Job::Files(_)
            | Job::Approvals(_) => self.part_refused(flight),
            job => {
                // Usually its page token is too old, so it starts again.
                self.set_back(job, Some(message));
                self.restart_walk(job);
            }
        }
        Ok(())
    }
}
