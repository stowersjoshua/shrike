//! Judging an edit whose answer was lost: whether Wrike has it.

use api::{Id, wire};
use model::{Edit, TaskId};
use store::{Entity, Intent, Slot, Trouble};

use crate::decide::{
    COMMENT_GONE, ERASED, GONE, Judge, NOT_CONFIRMED, Outcome, Verdict, about, aside, subject,
};
use crate::job::{Found, Subject};
use crate::same::{same_markup, same_value};
use crate::translate::file_name;
use crate::{MINUTE, Ms, Result, SECOND};

/// If nobody could look for longer than this after an answer was lost, somebody else may have
/// changed a link again. Unlike a task, a link does not tell when it was changed.
const SOON: Ms = 10 * MINUTE;
const UNREADABLE_SINCE: &str = "This change may have arrived, but Wrike has not been able to show \
    the task since. Look at the task in Wrike, then try again or discard the change.";
const MAYBE_CREATED: &str = "This task may have arrived, but Wrike has not been able to look for \
    it for more than half an hour. If you find it in Wrike, discard this one. If not, try again.";
const NOT_TOLD: &str = "This folder may have arrived, but Wrike does not tell which folder came from \
    here. If you find it in Wrike, discard this one. If not, try again.";
const MAYBE_ATTACHED: &str = "This file may have arrived, but Wrike has not been able to list the \
    files of the task for more than half an hour. If you find it in Wrike, discard this one. If \
    not, try again.";

impl Judge<'_> {
    /// An edit that was sent and whose answer is missing.
    pub fn uncertain(&self, intent: &Intent) -> Result<Verdict> {
        let verdict = self.outcome(intent)?;
        Ok(match (&verdict, &intent.edit) {
            (Verdict::Look(subject, _), edit) if self.is_hopeless(*subject)? => match edit {
                // Sending one of these again could make a second one, so the user has to decide.
                Edit::CreateTask(_) | Edit::CreateFolder(_) => {
                    aside(&about(intent.entity, MAYBE_CREATED))
                }
                Edit::AddAttachment { .. } => aside(MAYBE_ATTACHED),
                Edit::AddComment { .. } => Verdict::Do(Outcome::Aside(Trouble::MaybeSent)),
                _ => aside(&about(intent.entity, UNREADABLE_SINCE)),
            },
            _ => verdict,
        })
    }

    fn outcome(&self, intent: &Intent) -> Result<Verdict> {
        let lost = self.push.lost.get(&intent.id).copied().unwrap_or(0);
        // Requests can take effect after we gave up on them, and lists lag behind.
        let wait = match intent.edit {
            Edit::CreateTask(_) | Edit::CreateFolder(_) => 60 * SECOND,
            Edit::AddComment { .. } | Edit::AddAttachment { .. } => 45 * SECOND,
            _ => 30 * SECOND,
        };
        let Some(subject) = subject(intent) else { return Ok(aside(NOT_CONFIRMED)) };
        if let Subject::Task(task) = subject
            && let Some(verdict) = self.suspect(task, UNREADABLE_SINCE)?
        {
            return Ok(verdict);
        }
        if self.now < lost {
            return Ok(Verdict::Later(lost));
        }
        let Some(found) = self.push.look(subject, lost) else {
            return Ok(Verdict::Look(subject, lost));
        };
        let effect = match subject {
            Subject::Task(task) => self.effect_on_task(intent, task, found)?,
            Subject::Folder(folder) => self.effect_on_folder(intent, folder, found)?,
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
                _ if self.may_be_reversed(intent, subject)? => Outcome::Aside(Trouble::Conflict),
                _ => Outcome::Again,
            })
        } else if self.now < sure {
            Verdict::Later(sure)
        } else {
            Verdict::Look(subject, sure)
        })
    }

    /// Whether an edit that Wrike does not show may have arrived, and somebody has changed it back
    /// since. Then it must not be sent again unasked.
    fn may_be_reversed(&self, intent: &Intent, subject: Subject) -> Result<bool> {
        Ok(match subject {
            // The manual order belongs to everybody, so it does not matter.
            Subject::Task(_) if intent.slot == Slot::Place => false,
            Subject::Task(task) => {
                let before = self.push.notes.sent.get(&intent.id).copied().flatten();
                before.is_none() || before != self.view.changed_at(task)?
            }
            Subject::Folder(folder) => {
                let before = self.push.notes.sent.get(&intent.id).copied().flatten();
                before.is_none() || before != self.view.folder_changed_at(folder)?
            }
            Subject::Link(_) | Subject::LinksOf(_) => {
                let (lost, look) = (self.push.lost.get(&intent.id), self.push.looks.get(&subject));
                !matches!((lost, look), (Some(lost), Some(look)) if look.at - lost < SOON)
            }
            _ => false,
        })
    }

    pub(crate) fn shows(&self, intent: &Intent) -> Result<bool> {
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
    pub fn effect(&self, intent: &Intent, found: &Found) -> Option<Verdict> {
        match (&intent.edit, found) {
            (Edit::AddLink { .. }, found) => self.effect_on_links(intent, found),
            (Edit::CreateFolder(_), Found::Unclear) => Some(aside(NOT_TOLD)),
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
    pub fn alike_before(&self, intent: &Intent) -> Result<Vec<Id>> {
        let found = subject(intent).and_then(|subject| self.push.look(subject, 0));
        let mut alike: Vec<Id> = match found {
            Some(Found::Comments(comments)) => {
                self.alike_comments(intent, comments).map(|c| c.id.clone()).collect()
            }
            Some(Found::Files(files)) => {
                self.alike_files(intent, files).map(|f| f.id.clone()).collect()
            }
            _ => Vec::new(),
        };
        // A list can be older than what the store knows. On a second attempt the store may know
        // what the first one has made, so then this does not count.
        if !self.push.notes.before.contains_key(&intent.id)
            && let Edit::AddComment { task, .. } | Edit::AddAttachment { task, .. } = &intent.edit
            && let Some(detail) = self.view.detail(*task)?
        {
            let comments = detail.comments.iter().map(|comment| Entity::Comment(comment.id));
            let files = detail.attachments.iter().map(|file| Entity::Attachment(file.id));
            for entity in comments.chain(files) {
                alike.extend(self.view.remote_id(entity)?);
            }
        }
        Ok(alike)
    }
}
