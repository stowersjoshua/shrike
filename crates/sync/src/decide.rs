//! Judging one edit: what Wrike has, against what the user saw and what the user wants.

use std::cell::Cell;
use std::collections::BTreeMap;

use api::{Id, wire};
use model::{CommentId, Edit, LinkId, TaskId};
use store::{Entity, Intent, Slot, Trouble, Value, View};

use crate::job::{Found, Job, Subject};
use crate::push::Push;
use crate::reads::Reads;
use crate::same::{same_markup, same_value};
use crate::translate::file_name;
use crate::{MINUTE, Ms, Result, SECOND, Setback};

/// What was read longer ago is read again before something is written over it.
const FRESH: Ms = MINUTE;
/// How long a comment can still be taken back. Wrike notifies people at once.
const COMMENT_HOLD: Ms = 5 * SECOND;
/// Then the user should know, because something is wrong that trying again does not solve.
const MOST_ATTEMPTS: u32 = 10;

const NOT_CONFIRMED: &str = "Wrike did not confirm this change after several attempts. \
    Compare the task with Wrike, then try again or discard the change.";
const LINKED_OTHERWISE: &str =
    "These tasks are already linked in another way. Change that link instead.";
const COMMENT_GONE: &str = "The comment that this answers was deleted in Wrike. \
    Copy your text if you need it, then discard the reply.";
const UNREADABLE: &str = "Wrike has not been able to show this task for more than half an hour, so \
    the change was not sent. Look at the task in Wrike, then try again or discard the change.";
const UNREADABLE_SINCE: &str = "This change may have arrived, but Wrike has not been able to show \
    the task since. Look at the task in Wrike, then try again or discard the change.";
const ERASED: &str = "The task was erased in Wrike and cannot be brought back.";

/// What to do about an edit.
#[derive(Debug)]
pub(crate) enum Verdict {
    /// Something else has to happen first.
    Wait,
    /// Read this first, not earlier than at this time.
    Look(Subject, Ms),
    Later(Ms),
    /// Everything that is needed was read. The rest takes a look into the store, which is left
    /// for when there is room for another request.
    Unsure,
    Send,
    Do(Outcome),
}

/// A step in the outbox.
#[derive(Debug)]
pub(crate) enum Outcome {
    /// Wrike has it already.
    Seen,
    Removed,
    Link(Box<wire::Dependency>),
    Comment(Box<wire::Comment>),
    File(Box<wire::Attachment>),
    /// Wrike does not have it. Send it again.
    Again,
    Aside(Trouble),
}

fn aside(reason: &str) -> Verdict {
    Verdict::Do(Outcome::Aside(Trouble::Rejected(reason.to_owned())))
}

const GONE: Verdict = Verdict::Do(Outcome::Aside(Trouble::TaskGone));

pub(crate) struct Judge<'a> {
    pub now: Ms,
    /// Unix time in milliseconds.
    pub wall: i64,
    pub view: &'a View<'a>,
    pub push: &'a Push,
    pub reads: &'a Reads,
    pub troubles: &'a BTreeMap<Job, Setback>,
    /// The user's own id.
    pub me: Option<Id>,
    /// Until when the verdicts so far hold if nothing happens. After that a read is too old.
    pub until: Cell<Ms>,
}

impl Judge<'_> {
    /// An edit that Wrike does not have and that could go now. `is_quick` leaves out whatever
    /// needs the store.
    pub fn queued(&self, intent: &Intent, is_quick: bool) -> Result<Verdict> {
        let refused = self.push.refused.get(&intent.id);
        let since = refused.map_or(0, |(at, _)| *at).max(self.now - FRESH);
        let verdict = match (&intent.edit, intent.entity) {
            (Edit::CreateTask(_), _) => Verdict::Send,
            (Edit::AddLink { predecessor, .. }, _) => match refused {
                None => Verdict::Send,
                Some(_) => self.new_link(intent, *predecessor, since),
            },
            (Edit::ChangeLink { .. } | Edit::RemoveLink(_), Entity::Link(link)) => {
                self.link(intent, link, since, is_quick)?
            }
            (Edit::AddComment { .. }, _) => self.new_comment(intent, since),
            (Edit::ChangeComment { .. } | Edit::DeleteComment(_), Entity::Comment(comment)) => {
                self.comment(intent, comment, since, is_quick)?
            }
            (Edit::AddAttachment { task, .. }, _) => {
                match self.look(Subject::Files(*task), since) {
                    None => Verdict::Look(Subject::Files(*task), since),
                    Some(Found::Gone) => GONE,
                    Some(_) => Verdict::Send,
                }
            }
            (_, Entity::Task(task)) => self.task(intent, task, since, is_quick)?,
            _ => aside(NOT_CONFIRMED),
        };
        Ok(match (verdict, refused) {
            (Verdict::Look(subject, _), _) if self.is_hopeless(subject)? => aside(UNREADABLE),
            (Verdict::Send, Some((_, reason))) => {
                aside(&format!("Wrike refused this change: {reason}"))
            }
            (Verdict::Send, None) if intent.attempts >= MOST_ATTEMPTS => aside(NOT_CONFIRMED),
            (verdict, _) => verdict,
        })
    }

    /// What a read has shown, if it is not too old.
    fn look(&self, subject: Subject, since: Ms) -> Option<&Found> {
        let look = self.push.looks.get(&subject).filter(|look| look.at >= since)?;
        let old = look.at + FRESH + 1;
        if old > self.now {
            self.until.set(self.until.get().min(old));
        }
        Some(&look.found)
    }

    fn task(&self, intent: &Intent, task: TaskId, since: Ms, is_quick: bool) -> Result<Verdict> {
        if self.reads.suspects.contains_key(&task) {
            return Ok(Verdict::Wait);
        }
        let line = &self.push.line;
        let mut earlier = line
            .naming(Entity::Task(task))
            .take_while(|other| other.id < intent.id)
            .filter(|other| other.state.is_live() && !line.is_stuck(other));
        let waits = match intent.edit {
            // What the user changed before deleting a task goes first.
            Edit::DeleteTask(_) => earlier.next().is_some(),
            _ => earlier.any(|other| other.slot == Slot::Exists && other.entity == intent.entity),
        };
        let is_moving = intent.slot == Slot::Schedule
            && self.push.notes.moves.iter().any(|open| {
                open.by != intent.id && open.before.iter().any(|(moved, _)| *moved == task)
            });
        if waits || is_moving {
            return Ok(Verdict::Wait);
        }
        let subject = Subject::Task(task);
        let Some(found) = self.look(subject, since) else {
            return Ok(Verdict::Look(subject, since));
        };
        if is_quick {
            return Ok(Verdict::Unsure);
        }
        let is_gone = matches!(found, Found::Gone);
        let is_here = !is_gone && self.view.server_task(task)?.is_some();
        match (&intent.edit, is_here) {
            (Edit::DeleteTask(_), false) | (Edit::RestoreTask(_), true) => {
                return Ok(Verdict::Do(Outcome::Seen));
            }
            (Edit::RestoreTask(_), false) if is_gone => return Ok(aside(ERASED)),
            (Edit::DeleteTask(_), true) | (Edit::RestoreTask(_), false) => {
                return Ok(Verdict::Send);
            }
            (_, true) => {}
            (_, false) => {
                // Restoring a task brings its subtasks back.
                let is_coming_back = self.push.line.is_restoring();
                let restored = self.push.restored_at.unwrap_or(0);
                return Ok(if is_coming_back && !is_gone {
                    Verdict::Wait
                } else if self.look(subject, restored).is_none() {
                    Verdict::Look(subject, restored)
                } else {
                    GONE
                });
            }
        }
        self.compare(intent)
    }

    /// The heart of it: send only if Wrike still has what the user saw.
    fn compare(&self, intent: &Intent) -> Result<Verdict> {
        let current = self.view.current_value(intent.id)?;
        if same_value(intent.slot, &current, &intent.wanted) {
            return Ok(Verdict::Do(Outcome::Seen));
        }
        let moved = self.push.notes.moved.get(&intent.id).map(|to| Value::Schedule(*to));
        let is_expected = intent.slot == Slot::Place
            || same_value(intent.slot, &current, &intent.expected)
            || moved.is_some_and(|moved| same_value(intent.slot, &current, &moved));
        Ok(if is_expected { Verdict::Send } else { Verdict::Do(Outcome::Aside(Trouble::Conflict)) })
    }

    fn link(&self, intent: &Intent, link: LinkId, since: Ms, is_quick: bool) -> Result<Verdict> {
        let subject = Subject::Link(link);
        Ok(match self.look(subject, since) {
            None => Verdict::Look(subject, since),
            Some(_) if is_quick => Verdict::Unsure,
            Some(Found::Gone) if matches!(intent.edit, Edit::RemoveLink(_)) => {
                Verdict::Do(Outcome::Removed)
            }
            Some(_) => self.compare(intent)?,
        })
    }

    fn new_link(&self, intent: &Intent, predecessor: TaskId, since: Ms) -> Verdict {
        let subject = Subject::LinksOf(predecessor);
        match self.look(subject, since) {
            None => Verdict::Look(subject, since),
            Some(found) => self.effect_on_links(intent, found).unwrap_or(Verdict::Send),
        }
    }

    fn effect_on_links(&self, intent: &Intent, found: &Found) -> Option<Verdict> {
        let Edit::AddLink { predecessor, successor, kind, lag } = &intent.edit else {
            return None;
        };
        let Found::Links(links) = found else { return Some(GONE) };
        let id = |task: &TaskId| self.view.remote_id(Entity::Task(*task)).ok().flatten();
        let ends = (id(predecessor), id(successor));
        let link = links.iter().find(|link| {
            link.predecessor_id == ends.0 && link.successor_id == ends.1 && ends.0.is_some()
        })?;
        let is_same = link.relation_type == Some(crate::translate::relation(*kind))
            && link.lag_time.unwrap_or(0) == *lag;
        Some(if is_same {
            Verdict::Do(Outcome::Link(Box::new(link.clone())))
        } else {
            aside(LINKED_OTHERWISE)
        })
    }

    fn comment(
        &self,
        intent: &Intent,
        comment: CommentId,
        since: Ms,
        is_quick: bool,
    ) -> Result<Verdict> {
        let subject = Subject::Comment(comment);
        Ok(match self.look(subject, since) {
            None => Verdict::Look(subject, since),
            Some(_) if is_quick => Verdict::Unsure,
            Some(Found::Gone) if matches!(intent.edit, Edit::DeleteComment(_)) => {
                Verdict::Do(Outcome::Removed)
            }
            Some(Found::Gone) => aside("The comment was deleted in Wrike."),
            Some(_) => self.compare(intent)?,
        })
    }

    fn new_comment(&self, intent: &Intent, since: Ms) -> Verdict {
        let age = self.wall - intent.created.as_millisecond();
        if (0..COMMENT_HOLD).contains(&age) {
            return Verdict::Later(self.now + COMMENT_HOLD - age);
        }
        let Some(subject) = subject(intent) else { return GONE };
        let Some(found) = self.look(subject, since) else {
            return Verdict::Look(subject, since);
        };
        // Known only if it was on its way before. Then the user may be sending it again although
        // it has arrived in the meantime.
        if self.push.notes.before.contains_key(&intent.id)
            && let Some(verdict) = self.effect(intent, found)
        {
            return verdict;
        }
        match found {
            Found::Gone if matches!(subject, Subject::Replies(_)) => aside(COMMENT_GONE),
            Found::Gone => GONE,
            _ => Verdict::Send,
        }
    }

    fn setback(&self, subject: Subject) -> Result<Option<&Setback>> {
        let entity = match subject {
            Subject::Task(task) => Entity::Task(task),
            Subject::Link(link) => Entity::Link(link),
            _ => return Ok(self.push.job_for(subject, 0).and_then(|job| self.troubles.get(&job))),
        };
        let id = self.push.line.remote(self.view, entity)?;
        Ok(id.and_then(|id| self.reads.bad.get(&id)))
    }

    /// Whether Wrike answers about everything else, but not about this, and has not for long.
    fn is_hopeless(&self, subject: Subject) -> Result<bool> {
        Ok(self.setback(subject)?.is_some_and(Setback::is_hopeless))
    }

    /// Whether an edit waits for an answer that may not come soon.
    pub fn is_slow(&self, verdict: &Verdict) -> Result<bool> {
        let Verdict::Look(subject, _) = verdict else { return Ok(false) };
        Ok(self.setback(*subject)?.is_some_and(|setback| setback.count >= 2))
    }

    /// An edit that was sent and whose answer is missing.
    pub fn uncertain(&self, intent: &Intent) -> Result<Verdict> {
        let verdict = self.outcome(intent)?;
        Ok(match (&verdict, &intent.edit) {
            // Sending one of these again could make a second one, so only a look can settle it.
            (_, Edit::CreateTask(_) | Edit::AddAttachment { .. }) => verdict,
            (Verdict::Look(subject, _), edit) if self.is_hopeless(*subject)? => match edit {
                Edit::AddComment { .. } => Verdict::Do(Outcome::Aside(Trouble::MaybeSent)),
                _ => aside(UNREADABLE_SINCE),
            },
            _ => verdict,
        })
    }

    fn outcome(&self, intent: &Intent) -> Result<Verdict> {
        let lost = self.push.lost.get(&intent.id).copied().unwrap_or(0);
        // Requests can take effect after we gave up on them, and lists lag behind.
        let wait = match intent.edit {
            Edit::CreateTask(_) => 60 * SECOND,
            Edit::AddComment { .. } | Edit::AddAttachment { .. } => 45 * SECOND,
            _ => 30 * SECOND,
        };
        let Some(subject) = subject(intent) else { return Ok(aside(NOT_CONFIRMED)) };
        if let Subject::Task(task) = subject
            && self.reads.suspects.contains_key(&task)
        {
            return Ok(Verdict::Wait);
        }
        if self.now < lost {
            return Ok(Verdict::Later(lost));
        }
        let Some(found) = self.push.look(subject, lost) else {
            return Ok(Verdict::Look(subject, lost));
        };
        let effect = match subject {
            Subject::Task(task) => self.effect_on_task(intent, task, found)?,
            Subject::Link(_) | Subject::Comment(_) => {
                let removes = matches!(intent.edit, Edit::RemoveLink(_) | Edit::DeleteComment(_));
                match found {
                    Found::Gone if removes => Some(Verdict::Do(Outcome::Removed)),
                    // The judgment of an unsent edit says the rest.
                    Found::Gone => Some(Verdict::Do(Outcome::Again)),
                    _ => self.shows(intent)?.then_some(Verdict::Do(Outcome::Seen)),
                }
            }
            _ => self.effect(intent, found),
        };
        if let Some(verdict) = effect {
            return Ok(verdict);
        }
        let sure = lost + wait;
        Ok(if self.push.look(subject, sure).is_some() {
            Verdict::Do(match intent.edit {
                // People would be notified twice, so only the user can decide.
                Edit::AddComment { .. } => Outcome::Aside(Trouble::MaybeSent),
                _ => Outcome::Again,
            })
        } else if self.now < sure {
            Verdict::Later(sure)
        } else {
            Verdict::Look(subject, sure)
        })
    }

    fn shows(&self, intent: &Intent) -> Result<bool> {
        let current = self.view.current_value(intent.id)?;
        Ok(same_value(intent.slot, &current, &intent.wanted))
    }

    fn effect_on_task(
        &self,
        intent: &Intent,
        task: TaskId,
        found: &Found,
    ) -> Result<Option<Verdict>> {
        let is_gone = matches!(found, Found::Gone);
        let is_here = !is_gone && self.view.server_task(task)?.is_some();
        Ok(match (&intent.edit, is_here) {
            (Edit::DeleteTask(_), false) | (Edit::RestoreTask(_), true) => {
                Some(Verdict::Do(Outcome::Seen))
            }
            (Edit::DeleteTask(_), true) => None,
            (Edit::RestoreTask(_), false) => is_gone.then(|| aside(ERASED)),
            // Back in line, where it waits for a task that is being restored.
            (_, false) => Some(Verdict::Do(Outcome::Again)),
            (_, true) => self.shows(intent)?.then_some(Verdict::Do(Outcome::Seen)),
        })
    }

    /// Finds a new thing in a list of its kind.
    fn effect(&self, intent: &Intent, found: &Found) -> Option<Verdict> {
        match (&intent.edit, found) {
            (Edit::AddLink { .. }, found) => self.effect_on_links(intent, found),
            (Edit::AddComment { .. }, Found::Comments(comments)) => {
                let new =
                    self.alike_comments(intent, comments).find(|c| self.is_new(intent, &c.id));
                new.map(|comment| Verdict::Do(Outcome::Comment(Box::new(comment.clone()))))
            }
            (Edit::AddAttachment { .. }, Found::Files(files)) => {
                let new = self.alike_files(intent, files).find(|f| self.is_new(intent, &f.id));
                new.map(|file| Verdict::Do(Outcome::File(Box::new(file.clone()))))
            }
            (Edit::AddComment { reply_to: Some(_), .. }, Found::Gone) => Some(aside(COMMENT_GONE)),
            (Edit::AddComment { .. } | Edit::AddAttachment { .. }, Found::Gone) => Some(GONE),
            _ => None,
        }
    }

    fn is_new(&self, intent: &Intent, id: &Id) -> bool {
        let notes = &self.push.notes;
        let before = notes.before.get(&intent.id);
        !notes.ours.contains(id) && !before.is_some_and(|before| before.contains(id))
    }

    fn is_mine(&self, author: Option<&Id>) -> bool {
        self.me.is_none() || author.is_none() || self.me.as_ref() == author
    }

    fn alike_comments<'c>(
        &self,
        intent: &Intent,
        comments: &'c [wire::Comment],
    ) -> impl Iterator<Item = &'c wire::Comment> {
        let mine = match &intent.edit {
            Edit::AddComment { markup, .. } => markup.as_str(),
            _ => "",
        };
        comments.iter().filter(move |comment| {
            self.is_mine(comment.author_id.as_ref())
                && same_markup(comment.text.as_deref().unwrap_or_default(), mine)
        })
    }

    fn alike_files<'f>(
        &self,
        intent: &Intent,
        files: &'f [wire::Attachment],
    ) -> impl Iterator<Item = &'f wire::Attachment> {
        let name = match &intent.edit {
            Edit::AddAttachment { path, .. } => file_name(path),
            _ => String::new(),
        };
        files.iter().filter(move |file| {
            self.is_mine(file.author_id.as_ref()) && file.name.as_deref() == Some(&name)
        })
    }

    /// The things that look like this edit although it was not sent yet.
    pub fn alike_before(&self, intent: &Intent) -> Vec<Id> {
        let found = subject(intent).and_then(|subject| self.push.look(subject, 0));
        match found {
            Some(Found::Comments(comments)) => {
                self.alike_comments(intent, comments).map(|c| c.id.clone()).collect()
            }
            Some(Found::Files(files)) => {
                self.alike_files(intent, files).map(|f| f.id.clone()).collect()
            }
            _ => Vec::new(),
        }
    }
}

/// What to read to find out whether an edit has arrived.
pub(crate) fn subject(intent: &Intent) -> Option<Subject> {
    Some(match (&intent.edit, intent.entity) {
        (Edit::CreateTask(_), _) => Subject::Created(intent.id),
        (Edit::AddLink { predecessor, .. }, _) => Subject::LinksOf(*predecessor),
        (Edit::AddComment { reply_to: Some(root), .. }, _) => Subject::Replies(*root),
        (Edit::AddComment { task, .. }, _) => Subject::Comments(*task),
        (Edit::AddAttachment { task, .. }, _) => Subject::Files(*task),
        (_, Entity::Task(task)) => Subject::Task(task),
        (_, Entity::Link(link)) => Subject::Link(link),
        (_, Entity::Comment(comment)) => Subject::Comment(comment),
        (_, Entity::Attachment(_)) => return None,
    })
}

/// Whether an edit makes something new.
pub(crate) fn creates(edit: &Edit) -> bool {
    matches!(
        edit,
        Edit::CreateTask(_)
            | Edit::AddLink { .. }
            | Edit::AddComment { .. }
            | Edit::AddAttachment { .. }
    )
}
