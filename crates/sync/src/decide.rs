//! Judging one edit: what Wrike has, against what the user saw and what the user wants.

use std::cell::Cell;
use std::collections::BTreeMap;

use api::{Id, wire};
use jiff::Timestamp;
use model::{CommentId, Edit, EditId, FolderId, LinkId, TaskId};
use store::{Entity, Intent, Slot, Trouble, Value, View};

use crate::job::{Found, Job, Subject};
use crate::push::Push;
use crate::reads::Reads;
use crate::same::same_value;
use crate::{MINUTE, Ms, Result, SECOND, Setback};

/// What was read longer ago is read again before something is written over it.
pub(crate) const FRESH: Ms = MINUTE;
/// Tasks and their links belong to everybody. So they are read right before a write that changes
/// or moves them: this long after the answer, they are read again. The same if the answer itself
/// took longer.
pub(crate) const JUST_READ: Ms = 5 * SECOND;
/// If this many answers in a row are slow, the next one will be as well. Then the last one has to
/// do, or else nothing would ever leave. It also counts for longer, because an edit can need
/// several answers, one after the other.
const MOST_SLOW: u32 = 3;
/// How long a comment can still be taken back. Wrike notifies people at once.
pub(crate) const COMMENT_HOLD: Ms = 5 * SECOND;
/// Then the user should know, because something is wrong that trying again does not solve.
const MOST_ATTEMPTS: u32 = 10;

/// For the user: the same text about an edit of a folder.
pub(crate) fn about(entity: Entity, text: &str) -> String {
    if !matches!(entity, Entity::Folder(_)) {
        return text.to_owned();
    }
    text.replace("the task", "the folder").replace("his task", "his folder")
}

pub(crate) const NOT_CONFIRMED: &str = "Wrike did not confirm this change after several attempts. \
    Compare the task with Wrike, then try again or discard the change.";
pub(crate) const LINKED_OTHERWISE: &str =
    "These tasks are already linked in another way. Change that link instead.";
pub(crate) const COMMENT_GONE: &str = "The comment that this answers was deleted in Wrike. \
    Copy your text if you need it, then discard the reply.";
pub(crate) const UNREADABLE: &str = "Wrike has not been able to show this task for more than half an hour, so \
    the change was not sent. Look at the task in Wrike, then try again or discard the change.";
pub(crate) const ERASED: &str = "The task was erased in Wrike and cannot be brought back.";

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
    /// It is not needed any more, and nobody has to know. For good if something else is there.
    Drop {
        is_replaced: bool,
    },
}

pub(crate) fn aside(reason: &str) -> Verdict {
    Verdict::Do(Outcome::Aside(Trouble::Rejected(reason.to_owned())))
}

pub(crate) const GONE: Verdict = Verdict::Do(Outcome::Aside(Trouble::TaskGone));

pub(crate) struct Judge<'a> {
    pub now: Ms,
    /// The same moment on the clock on the wall.
    pub wall: Timestamp,
    pub view: &'a View<'a>,
    pub push: &'a Push,
    pub reads: &'a Reads,
    pub troubles: &'a BTreeMap<Job, Setback>,
    /// How often in a row Wrike did not say which tasks are in a folder.
    pub refusals: &'a BTreeMap<FolderId, u32>,
    /// How often the search for a new folder failed.
    pub failed_searches: &'a BTreeMap<EditId, Setback>,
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
        // What was read before the user made the edit can be older than what the user saw, and
        // what somebody changed in between must not be taken for that.
        let known = self.push.line.since(intent.id);
        let since = refused.map_or(0, |(at, _)| *at).max(known).max(self.now - FRESH);
        let verdict = match (&intent.edit, intent.entity) {
            (Edit::CreateTask(_) | Edit::CreateFolder(_), _) => self.new_thing(intent, known)?,
            (Edit::AddLink { .. }, _) if intent.comes_back => {
                self.returning_link(intent, since, is_quick)?
            }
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
                    Some(found) => self.arrived(intent, found).unwrap_or(match found {
                        Found::Gone => GONE,
                        _ => Verdict::Send,
                    }),
                }
            }
            (_, Entity::Task(task)) => self.task(intent, task, since, is_quick)?,
            (_, Entity::Folder(folder)) => self.folder(intent, folder, since, is_quick)?,
            _ => aside(NOT_CONFIRMED),
        };
        let verdict = match verdict {
            Verdict::Send => self.place(intent, since, refused.is_some())?.unwrap_or(verdict),
            verdict => verdict,
        };
        Ok(match (verdict, refused) {
            (Verdict::Look(subject, _), _) if self.is_hopeless(subject)? => {
                aside(&about(subject.entity().unwrap_or(intent.entity), UNREADABLE))
            }
            (Verdict::Send, Some((_, reason))) => {
                aside(&format!("Wrike refused this change: {reason}"))
            }
            (Verdict::Send, None) if intent.attempts >= MOST_ATTEMPTS => {
                aside(&about(intent.entity, NOT_CONFIRMED))
            }
            (verdict, _) => verdict,
        })
    }

    /// What a read has shown, if it is not too old.
    pub fn look(&self, subject: Subject, since: Ms) -> Option<&Found> {
        let look = self.push.looks.get(&subject).filter(|look| look.at >= since)?;
        let old = look.at + FRESH + 1;
        if old > self.now {
            self.until.set(self.until.get().min(old));
        }
        Some(&look.found)
    }

    fn task(&self, intent: &Intent, task: TaskId, since: Ms, is_quick: bool) -> Result<Verdict> {
        if let Some(verdict) = self.suspect(task, UNREADABLE)? {
            return Ok(verdict);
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
        let is_moving = matches!(intent.slot, Slot::Schedule | Slot::Exists)
            && self.push.notes.moves.iter().any(|open| {
                open.by != intent.id && open.before.iter().any(|(moved, _)| *moved == task)
            });
        if waits || is_moving {
            return Ok(Verdict::Wait);
        }
        let subject = Subject::Task(task);
        let is_deletion = matches!(intent.edit, Edit::DeleteTask(_));
        let Some(found) = self.just_read(subject, since) else {
            // While Wrike does not show one of its links, there is no use in reading the task again.
            let links = match is_deletion && self.look(subject, since).is_some() {
                true => self.links_first(task, since)?,
                false => None,
            };
            return Ok(links.unwrap_or(Verdict::Look(subject, since)));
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
            (Edit::DeleteTask(_), true) => {
                let links = self.links_first(task, since)?;
                return links.map_or_else(|| self.deletion(intent), Ok);
            }
            (Edit::RestoreTask(_), false) => return Ok(Verdict::Send),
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

    /// What to do before a task is deleted. The user may want it back, so it has to be known which
    /// links go with it.
    fn links_first(&self, task: TaskId, since: Ms) -> Result<Option<Verdict>> {
        let family = self.view.goes_along(task)?;
        if self.has_unknown_links(task) || family.len() > 1 && self.has_unread_links()? {
            return Ok(Some(Verdict::Wait));
        }
        let link = self.doubtful_link(&family)?;
        Ok(link.map(|link| Verdict::Look(Subject::Link(link), since)))
    }

    /// Whether a task names links that nobody has read yet, as when a colleague has just made them.
    fn has_unknown_links(&self, task: TaskId) -> bool {
        let unknown = self.push.unknown_links.get(&task).into_iter().flatten();
        unknown.into_iter().any(|link| !self.reads.is_bad(link))
    }

    /// The same for any task. Subtasks are not read before their parent task is deleted.
    fn has_unread_links(&self) -> Result<bool> {
        let hopeless = |link| self.reads.is_bad(link) || self.reads.gave_up(link, self.now);
        Ok(self.view.links_to_fetch()?.iter().any(|link| !hopeless(link)))
    }

    /// A link that a task no longer names. Right after it was made, the answer can be older.
    fn doubtful_link(&self, tasks: &[TaskId]) -> Result<Option<LinkId>> {
        for link in self.view.doubtful_links(tasks)? {
            if !self.is_hopeless(Subject::Link(link))? {
                return Ok(Some(link));
            }
        }
        Ok(None)
    }

    /// A task that could not be read once may be gone. A second look tells, but not at once.
    pub fn suspect(&self, task: TaskId, hopeless: &str) -> Result<Option<Verdict>> {
        if !self.reads.suspects.contains_key(&task) {
            return Ok(None);
        }
        let is_hopeless = self.is_hopeless(Subject::Task(task))?;
        Ok(Some(if is_hopeless { aside(hopeless) } else { Verdict::Wait }))
    }

    /// What Wrike has told just now.
    pub fn just_read(&self, subject: Subject, since: Ms) -> Option<&Found> {
        let found = self.look(subject, since)?;
        let look = self.push.looks.get(&subject)?;
        let longer = match look.slow {
            0 => 0,
            slow if slow < MOST_SLOW => return None,
            _ => 2 * (look.came - look.at),
        };
        let old = look.came + JUST_READ + longer + 1;
        if old > self.now {
            self.until.set(self.until.get().min(old));
        }
        (old > self.now).then_some(found)
    }

    /// A deletion takes away everything, so all of it has to be as the user saw it.
    pub(crate) fn deletion(&self, intent: &Intent) -> Result<Verdict> {
        let changes = self.view.changes_since_seen(intent.id)?;
        let moved = self.moved_to(intent);
        let is_known = |(slot, then, now): &(Slot, Value, Value)| {
            same_value(*slot, then, now)
                || moved.as_ref().is_some_and(|moved| same_value(*slot, moved, now))
        };
        let is_as_seen = changes.is_some_and(|changes| changes.iter().all(is_known));
        Ok(if is_as_seen { Verdict::Send } else { Verdict::Do(Outcome::Aside(Trouble::Conflict)) })
    }

    /// A new task or folder leaves without a look, unless it may already have arrived and the user wants to
    /// try again. If looking still does not work, the user has the last word.
    fn new_thing(&self, intent: &Intent, since: Ms) -> Result<Verdict> {
        let subject = Subject::Created(intent.id);
        let is_new = !self.push.notes.sent.contains_key(&intent.id);
        if is_new || self.look(subject, since).is_some() {
            return Ok(Verdict::Send);
        }
        let fails = self.setback(subject)?.is_some_and(|setback| setback.count >= 2);
        Ok(if fails { Verdict::Send } else { Verdict::Look(subject, since) })
    }

    /// The heart of it: send only if Wrike still has what the user saw.
    pub(crate) fn compare(&self, intent: &Intent) -> Result<Verdict> {
        let current = self.view.current_value(intent.id)?;
        if same_value(intent.slot, &current, &intent.wanted) {
            // Sending it once more does no harm, and leaving it out would lose it.
            let is_first = intent.attempts == 0 && !self.push.refused.contains_key(&intent.id);
            let is_doubtful = is_first && self.view.was_just_replaced(intent)?;
            return Ok(if is_doubtful { Verdict::Send } else { Verdict::Do(Outcome::Seen) });
        }
        let moved = self.moved_to(intent);
        let is_expected = intent.slot == Slot::Place
            || same_value(intent.slot, &current, &intent.expected)
            || moved.is_some_and(|moved| same_value(intent.slot, &current, &moved));
        Ok(if is_expected { Verdict::Send } else { Verdict::Do(Outcome::Aside(Trouble::Conflict)) })
    }

    /// The dates that Wrike gave a task because of another edit, after the user made this one.
    fn moved_to(&self, intent: &Intent) -> Option<Value> {
        let notes = &self.push.notes;
        let to = notes.moved.get(&intent.id).or_else(|| {
            let task = intent.edit.task().filter(|_| intent.slot == Slot::Schedule)?;
            // It takes back an edit that was still waiting when Wrike moved the task.
            let known = notes.watched.get(&task).filter(|known| !known.is_doubtful)?;
            let was_there =
                same_value(Slot::Schedule, &intent.expected, &Value::Schedule(known.before));
            was_there.then_some(&known.after)
        });
        to.map(|to| Value::Schedule(*to))
    }

    fn link(&self, intent: &Intent, link: LinkId, since: Ms, is_quick: bool) -> Result<Verdict> {
        let subject = Subject::Link(link);
        Ok(match self.just_read(subject, since) {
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

    pub fn effect_on_links(&self, intent: &Intent, found: &Found) -> Option<Verdict> {
        let Edit::AddLink { predecessor, successor, kind, lag } = &intent.edit else {
            return None;
        };
        if intent.comes_back {
            // Back in line, a closer look tells the rest.
            let is_gone = matches!(found, Found::Gone);
            let known =
                self.linked_already(intent, [*predecessor, *successor], found).ok().flatten();
            return known.or(is_gone.then_some(Verdict::Do(Outcome::Again)));
        }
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
        Ok(match self.just_read(subject, since) {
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
        let due = self.push.line.since(intent.id) + COMMENT_HOLD;
        if self.now < due {
            return Verdict::Later(due);
        }
        let Some(subject) = subject(intent) else { return GONE };
        let Some(found) = self.look(subject, since) else {
            return Verdict::Look(subject, since);
        };
        if let Some(verdict) = self.arrived(intent, found) {
            return verdict;
        }
        match found {
            Found::Gone if matches!(subject, Subject::Replies(_)) => aside(COMMENT_GONE),
            Found::Gone => GONE,
            _ => Verdict::Send,
        }
    }

    /// Something new that was on its way before. The user may be sending it again although it has
    /// arrived in the meantime.
    fn arrived(&self, intent: &Intent, found: &Found) -> Option<Verdict> {
        self.push.notes.before.get(&intent.id).and_then(|_| self.effect(intent, found))
    }

    pub fn setback(&self, subject: Subject) -> Result<Option<&Setback>> {
        let entity = match subject {
            Subject::Task(task) => Entity::Task(task),
            Subject::Link(link) => Entity::Link(link),
            Subject::Created(edit) if self.push.makes_folder(edit) => {
                return Ok(self.failed_searches.get(&edit));
            }
            _ => return Ok(self.push.job_for(subject, 0).and_then(|job| self.troubles.get(&job))),
        };
        let id = self.push.line.remote(self.view, entity)?;
        Ok(id.and_then(|id| self.reads.bad.get(&id)))
    }

    /// Whether Wrike answers about everything else, but not about this, and has not for long.
    pub fn is_hopeless(&self, subject: Subject) -> Result<bool> {
        Ok(self.setback(subject)?.is_some_and(Setback::is_hopeless))
    }

    /// Whether an edit waits for an answer that may not come soon.
    pub fn is_slow(&self, verdict: &Verdict) -> Result<bool> {
        let Verdict::Look(subject, _) = verdict else { return Ok(false) };
        Ok(self.setback(*subject)?.is_some_and(|setback| setback.count >= 2))
    }
}

/// What to read to find out whether an edit has arrived.
pub(crate) fn subject(intent: &Intent) -> Option<Subject> {
    Some(match (&intent.edit, intent.entity) {
        (Edit::CreateTask(_) | Edit::CreateFolder(_), _) => Subject::Created(intent.id),
        (Edit::AddLink { predecessor, .. }, _) => Subject::LinksOf(*predecessor),
        (Edit::AddComment { reply_to: Some(root), .. }, _) => Subject::Replies(*root),
        (Edit::AddComment { task, .. }, _) => Subject::Comments(*task),
        (Edit::AddAttachment { task, .. }, _) => Subject::Files(*task),
        (_, Entity::Task(task)) => Subject::Task(task),
        (_, Entity::Link(link)) => Subject::Link(link),
        (_, Entity::Comment(comment)) => Subject::Comment(comment),
        (_, Entity::Folder(folder)) => Subject::Folder(folder),
        (_, Entity::Attachment(_)) => return None,
    })
}

/// Whether an edit makes something new.
pub(crate) fn creates(edit: &Edit) -> bool {
    matches!(
        edit,
        Edit::CreateTask(_)
            | Edit::CreateFolder(_)
            | Edit::AddLink { .. }
            | Edit::AddComment { .. }
            | Edit::AddAttachment { .. }
    )
}
