//! Says what a change is, in the words of the user. What is not in here, the user has not agreed
//! to, so every value that an edit sets is named.

use std::collections::BTreeSet;

use model::dates_input::format_duration;
use model::{CommentId, Edit, FieldId, FolderId, Importance, LinkId, NewTask, Schedule, TaskId};
use serde_json::Value;

use super::args::is_invisible;
use super::draft::Known;
use super::gate::{Besides, Shown, mentions, touched};
use super::show::{IMPORTANCE, LINK_KINDS, Writer, word};
use super::sight::Sight;
use super::text::readable;
use crate::access::Kind;
use crate::book::Change;

/// Characters of one text. As many as a comment can have.
const MOST_SHOWN: usize = 20_000;
/// Titles in one line.
const MOST_TITLES: usize = 20;

pub(super) fn describe(
    sight: &Sight,
    known: &Known,
    edits: &[Edit],
    kinds: &BTreeSet<Kind>,
    besides: &Besides,
) -> Shown {
    let words = Words { sight, known, writer: Writer::new(sight) };
    let mut lines: Vec<(usize, Vec<String>)> = edits
        .iter()
        .enumerate()
        .map(|(nth, edit)| (known.asked(nth), words.details(edit, besides)))
        .collect();
    lines.sort_by_key(|(nth, _)| *nth);
    let mut details: Vec<String> = lines.into_iter().flat_map(|(_, lines)| lines).collect();
    details.extend(following(besides));
    if !known.was_there.is_empty() || !known.was_there_folders.is_empty() {
        // Nobody here knows what that is.
        details.push("What was put into these after the snapshot comes back as well".to_owned());
    }
    if !besides.others.is_empty() {
        let line = some(&besides.others);
        details.push(format!("As far as Shrike knows, somebody else has deleted this: {line}"));
    }
    Shown { label: words.label(edits, kinds), details }
}

/// The tasks that Wrike moves with others.
pub(super) fn following(besides: &Besides) -> Option<String> {
    let line = some(&besides.followers);
    (!line.is_empty()).then(|| format!("Wrike also moves what waits for this: {line}"))
}

fn some(titles: &[String]) -> String {
    let mut line =
        titles.iter().take(MOST_TITLES).map(|title| quoted(title)).collect::<Vec<_>>().join(", ");
    if titles.len() > MOST_TITLES {
        line += &format!(" and {} more", titles.len() - MOST_TITLES);
    }
    line
}

/// `below` is how many tasks go with it.
pub(super) fn deleting(title: &str, below: usize) -> String {
    format!("Delete {}", with_below(title, below))
}

fn with_below(title: &str, below: usize) -> String {
    let title = quoted(title);
    match below {
        0 => title,
        1 => format!("{title} and the task below it"),
        _ => format!("{title} and the {below} tasks below it"),
    }
}

/// What becomes of the folders of a change when it is taken back.
pub(super) fn taking_back_folders(sight: &Sight, change: &Change) -> Vec<String> {
    let title = |id: &FolderId| {
        let folder = sight.catalog.folders.get(id);
        folder.map_or_else(|| format!("folder {}", id.0), |folder| quoted(&folder.title))
    };
    let gone = change.folders.iter().chain(&change.restored_folders);
    let renamed = change.renamed_folders.iter();
    gone.map(|id| format!("Delete the folder {}", title(id)))
        .chain(renamed.map(|(id, old)| format!("Rename {} to {}", title(id), quoted(old))))
        .collect()
}

pub(super) fn restoring(title: &str) -> String {
    format!("{}: back to how it was before", quoted(title))
}

struct Words<'a> {
    sight: &'a Sight,
    known: &'a Known,
    writer: Writer<'a>,
}

/// What an edit is mainly about.
#[derive(PartialEq)]
enum Subject {
    /// The number of the edit, because it has no id yet.
    New(usize),
    Task(TaskId),
    Folder(FolderId),
}

impl Words<'_> {
    /// What the change is, in one line. In the imperative, like the labels of the views.
    fn label(&self, edits: &[Edit], kinds: &BTreeSet<Kind>) -> String {
        let mut subjects: Vec<(Subject, String)> = Vec::new();
        for (nth, edit) in edits.iter().enumerate() {
            let subject = match edit {
                Edit::CreateTask(new) => (Subject::New(nth), new.title.clone()),
                Edit::CreateFolder(new) => (Subject::New(nth), new.title.clone()),
                Edit::RenameFolder(id, _) | Edit::DeleteFolder(id) | Edit::RestoreFolder(id) => {
                    (Subject::Folder(*id), self.folder_title(*id))
                }
                _ => {
                    let tasks = touched(self.known, edit).map(|(tasks, _)| tasks);
                    let Some(id) = tasks.unwrap_or_default().first().copied() else { continue };
                    (Subject::Task(id), self.task_title(id))
                }
            };
            if !subjects.iter().any(|(known, _)| *known == subject.0) {
                subjects.push(subject);
            }
        }
        let verb = verb(edits, kinds);
        match &subjects[..] {
            [(_, title)] => format!("{verb} “{}”", shorten(&one_line(title), 80)),
            all => {
                let is_folder = |(subject, _): &&(Subject, String)| match subject {
                    Subject::Folder(_) => true,
                    Subject::New(nth) => matches!(edits.get(*nth), Some(Edit::CreateFolder(_))),
                    Subject::Task(_) => false,
                };
                let folders = all.iter().filter(is_folder).count();
                let count = |n: usize, what: &str| match n {
                    0 => None,
                    1 => Some(format!("1 {what}")),
                    _ => Some(format!("{n} {what}s")),
                };
                let what = [count(all.len() - folders, "task"), count(folders, "folder")];
                let what = what.into_iter().flatten().collect::<Vec<_>>().join(" and ");
                format!("{} {what}", verb.trim_end_matches(" the folder"))
            }
        }
    }

    fn task_title(&self, id: TaskId) -> String {
        let title = self.known.tasks.get(&id).map(|task| &task.title);
        let title = title.or_else(|| self.known.gone.get(&id));
        title.cloned().unwrap_or_else(|| format!("task {}", id.0))
    }

    fn folder_title(&self, id: FolderId) -> String {
        let title = self.sight.catalog.folders.get(&id).map(|folder| &folder.title);
        let title = title.or_else(|| self.known.gone_folders.get(&id));
        title.cloned().unwrap_or_else(|| format!("folder {}", id.0))
    }

    fn title(&self, id: &TaskId) -> String {
        quoted(&self.task_title(*id))
    }

    fn folder(&self, id: &FolderId) -> String {
        format!("“{}”", one_line(&self.sight.path(*id)))
    }

    fn field(&self, id: TaskId, field: FieldId, value: Option<&model::FieldValue>) -> String {
        let write = |value: Option<&model::FieldValue>| match value.map(|v| self.writer.value(v)) {
            None => "nothing".to_owned(),
            Some(Value::String(text)) => one_line(&text),
            Some(value) => one_line(&value.to_string()),
        };
        let before = self.known.tasks.get(&id).and_then(|task| task.fields.get(&field));
        let name = one_line(&self.writer.field_name(field));
        format!("{}: {name}: {} → {}", self.title(&id), write(before), write(value))
    }

    /// One edit, a line for each part of it.
    fn details(&self, edit: &Edit, besides: &Besides) -> Vec<String> {
        let writer = &self.writer;
        let title = |id: &TaskId| self.title(id);
        let folder = |id: &FolderId| self.folder(id);
        let person = |id| one_line(&writer.person(id));
        let mut lines = match edit {
            Edit::CreateTask(new) => self.new_task(new),
            Edit::DeleteTask(id) => {
                let below = besides.below.get(id).map_or(0, |below| below.len());
                vec![deleting(&self.task_title(*id), below)]
            }
            Edit::RestoreTask(id) => {
                let below = besides.below.get(id).map_or(0, |below| below.len());
                vec![format!("Restore {}", with_below(&self.task_title(*id), below))]
            }
            Edit::SetTitle(id, new) => {
                vec![format!("{}: the title “{}”", title(id), one_line(new))]
            }
            Edit::SetStatus(id, new) => {
                let before = self.known.tasks.get(id).map_or("", |task| writer.status(task.status));
                vec![format!("{}: {before} → {}", title(id), writer.status(*new))]
            }
            Edit::SetImportance(id, new) => {
                let before = self.known.tasks.get(id).map(|task| task.importance);
                let before = before.map_or("", |before| word(&IMPORTANCE, before));
                let new = word(&IMPORTANCE, *new);
                vec![format!("{}: {before} → {new} importance", title(id))]
            }
            Edit::SetSchedule(id, new) => {
                let before = self.known.tasks.get(id).map(|task| dates(&task.schedule));
                vec![format!("{}: {} → {}", title(id), before.unwrap_or_default(), dates(new))]
            }
            Edit::SetField(id, field, value) => vec![self.field(*id, *field, value.as_ref())],
            Edit::SetDescription(id, text) => {
                let before = self.known.descriptions.get(id).map_or("", String::as_str);
                let mut lines = vec![format!("{}: the description", title(id))];
                lines.extend(difference(before, text));
                lines
            }
            Edit::AddAssignee(id, who) => vec![format!("{}: assign {}", title(id), person(*who))],
            Edit::RemoveAssignee(id, who) => {
                vec![format!("{}: no longer assign {}", title(id), person(*who))]
            }
            Edit::AddFolder(id, to) => vec![format!("{}: into {}", title(id), folder(to))],
            Edit::RemoveFolder(id, from) => vec![format!("{}: out of {}", title(id), folder(from))],
            Edit::AddParent(id, to) => vec![format!("{}: below {}", title(id), title(to))],
            Edit::RemoveParent(id, from) => {
                vec![format!("{}: no longer below {}", title(id), title(from))]
            }
            Edit::MoveNextTo { task, anchor, .. } => {
                vec![format!("{}: next to {}", title(task), title(anchor))]
            }
            Edit::AddLink { predecessor, successor, kind, lag } => vec![format!(
                "{} waits for {}, {}{}",
                title(successor),
                title(predecessor),
                word(&LINK_KINDS, *kind).replace('_', " "),
                if *lag == 0 { String::new() } else { format!(", {}", format_duration(*lag)) }
            )],
            Edit::ChangeLink { link, kind, lag } => {
                let write = |kind, lag| {
                    let kind = word(&LINK_KINDS, kind).replace('_', " ");
                    format!("{kind}, {}", format_duration(lag))
                };
                let before = self.known.links.get(link).map(|link| write(link.kind, link.lag));
                let (before, new) = (before.unwrap_or_default(), write(*kind, *lag));
                vec![format!("Link {}: {before} → {new}", self.link(*link))]
            }
            Edit::RemoveLink(link) => vec![format!("No link {}", self.link(*link))],
            Edit::AddComment { task, markup, .. } => {
                vec![format!("Comment on {}", title(task)), cut(&readable(markup))]
            }
            Edit::ChangeComment { comment, markup } => {
                let before = self.known.comments.get(comment).map(|(_, one)| one.markup.as_str());
                let mut lines = vec![format!("Change the comment on {}", self.of(*comment))];
                lines.extend(difference(before.unwrap_or_default(), markup));
                lines
            }
            Edit::DeleteComment(comment) => {
                let before = self.known.comments.get(comment);
                let text = before.map(|(_, comment)| cut(&readable(&comment.markup)));
                let line = format!("Delete the comment on {}", self.of(*comment));
                std::iter::once(line).chain(text).collect()
            }
            Edit::AddAttachment { task, path } => {
                let path = one_line(&path.display().to_string());
                vec![format!("Attach {path} to {}", title(task))]
            }
            Edit::CreateFolder(new) => {
                vec![format!("New folder {} in {}", quoted(&new.title), folder(&new.parent))]
            }
            Edit::RenameFolder(id, new) => {
                vec![format!("Rename {} to “{}”", folder(id), one_line(new))]
            }
            Edit::DeleteFolder(id) => vec![format!("Delete the folder {}", folder(id))],
            Edit::RestoreFolder(id) => {
                let title = quoted(&self.folder_title(*id));
                vec![match besides.inside.get(id).map_or(0, |inside| inside.len()) {
                    0 => format!("Restore the folder {title}"),
                    1 => format!("Restore the folder {title} and the task in it"),
                    all => format!("Restore the folder {title} and the {all} tasks in it"),
                }]
            }
        };
        let mentions = mentions(self.sight, self.known, edit).unwrap_or_default();
        if !mentions.is_empty() {
            lines.push(format!("This notifies {}", one_line(&mentions.join(", "))));
        }
        lines
    }

    fn new_task(&self, new: &NewTask) -> Vec<String> {
        let mut line = format!("New task “{}”", one_line(&new.title));
        if let Some(id) = &new.folder {
            line += &format!(" in {}", self.folder(id));
        }
        if let Some(id) = &new.parent {
            line += &format!(" below {}", self.title(id));
        }
        if let Some((anchor, _)) = &new.place {
            line += &format!(" next to {}", self.title(anchor));
        }
        if let Some(id) = new.status {
            line += &format!(", {}", self.writer.status(id));
        }
        if new.schedule != Schedule::UNSCHEDULED {
            line += &format!(", {}", dates(&new.schedule));
        }
        if new.importance != Importance::Normal {
            line += &format!(", {} importance", word(&IMPORTANCE, new.importance));
        }
        if !new.assignees.is_empty() {
            let people = new.assignees.iter().map(|id| one_line(&self.writer.person(*id)));
            line += &format!(", for {}", people.collect::<Vec<_>>().join(", "));
        }
        let mut lines = vec![line];
        if !new.description.is_empty() {
            lines.push(cut(&readable(&new.description)));
        }
        lines
    }

    fn link(&self, id: LinkId) -> String {
        self.known.links.get(&id).map_or_else(String::new, |link| {
            format!("from {} to {}", self.title(&link.predecessor), self.title(&link.successor))
        })
    }

    fn of(&self, id: CommentId) -> String {
        let task = self.known.comments.get(&id).map(|(task, _)| self.title(task));
        task.unwrap_or_default()
    }
}

fn verb(edits: &[Edit], kinds: &BTreeSet<Kind>) -> &'static str {
    let is_all = |test: fn(&Edit) -> bool| edits.iter().all(test);
    let mut kinds = kinds.iter().filter(|kind| **kind != Kind::Mentions);
    match (kinds.next(), kinds.next()) {
        _ if is_all(|edit| matches!(edit, Edit::CreateTask(_))) => "Create",
        _ if is_all(|e| matches!(e, Edit::RestoreTask(_) | Edit::RestoreFolder(_))) => "Restore",
        _ if is_all(|edit| matches!(edit, Edit::CreateFolder(_))) => "Create the folder",
        _ if is_all(|edit| matches!(edit, Edit::RenameFolder(..))) => "Rename the folder",
        _ if is_all(|edit| matches!(edit, Edit::DeleteFolder(_))) => "Delete the folder",
        _ if is_all(|edit| matches!(edit, Edit::AddComment { .. })) => "Comment on",
        (Some(kind), None) => match kind {
            Kind::Text => "Change the text of",
            Kind::Status => "Change the status of",
            Kind::Dates => "Change the dates of",
            Kind::People => "Change who works on",
            Kind::Fields => "Change fields of",
            Kind::Places => "Move",
            Kind::Links => "Change links of",
            Kind::Comments => "Change a comment on",
            Kind::Files => "Attach a file to",
            Kind::Delete => "Delete",
            Kind::Create | Kind::Mentions | Kind::Folders => "Change",
        },
        _ => "Change",
    }
}

/// What is no longer there and what is new, without the lines around it that stay.
fn difference(before: &str, after: &str) -> Vec<String> {
    let (before, after) = (readable(before), readable(after));
    let old: Vec<&str> = before.lines().collect();
    let new: Vec<&str> = after.lines().collect();
    let start = old.iter().zip(&new).take_while(|(old, new)| old == new).count();
    let (old, new) = (&old[start..], &new[start..]);
    let end = old.iter().rev().zip(new.iter().rev()).take_while(|(old, new)| old == new).count();
    let (old, new) = (&old[..old.len() - end], &new[..new.len() - end]);
    let part = |name: &str, lines: &[&str]| {
        let text = lines.join("\n");
        (!text.trim().is_empty()).then(|| format!("{name}:\n{}", cut(text.trim_matches('\n'))))
    };
    let parts: Vec<String> =
        [part("Without", old), part("With", new)].into_iter().flatten().collect();
    if parts.is_empty() { vec!["Only how the text looks".to_owned()] } else { parts }
}

/// A long text, and how much of it is not shown.
fn cut(text: &str) -> String {
    let text: String =
        text.trim().chars().map(|c| if c != '\n' && is_invisible(c) { '�' } else { c }).collect();
    match text.char_indices().nth(MOST_SHOWN) {
        Some((at, _)) => {
            let more = text[at..].chars().count();
            format!("{}…\n({more} more characters are not shown here)", &text[..at])
        }
        None => text,
    }
}

fn quoted(title: &str) -> String {
    format!("“{}”", shorten(&one_line(title), 120))
}

/// Nothing that an agent or a colleague writes may look like a line of its own, or hide the rest.
fn one_line(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '\n' | '\r' | '\t' => ' ',
            c if is_invisible(c) => '�',
            c => c,
        })
        .collect()
}

fn shorten(text: &str, most: usize) -> String {
    match text.char_indices().nth(most) {
        Some((at, _)) => format!("{}…", text[..at].trim_end()),
        None => text.to_owned(),
    }
}

fn dates(schedule: &Schedule) -> String {
    let day = |day: jiff::civil::Date| day.strftime("%b %-d, %Y").to_string();
    match schedule {
        Schedule::Backlog { duration: None } => "no dates".to_owned(),
        Schedule::Backlog { duration: Some(minutes) } => {
            format!("no dates ({})", format_duration(*minutes))
        }
        Schedule::Milestone { due } => format!("milestone on {}", day(due.date())),
        Schedule::Planned { start, due, duration, work_on_weekends } => {
            let weekends = if *work_on_weekends { ", also on weekends" } else { "" };
            let (start, due) = (day(start.date()), day(due.date()));
            format!("{start} to {due} ({}{weekends})", format_duration(*duration))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_differs_in_a_long_text_is_shown() {
        let old = "one<br>two<br>three";
        assert_eq!(difference(old, "one<br>two<br>three<br>four"), ["With:\nfour"]);
        assert_eq!(difference(old, "one<br>2<br>three"), ["Without:\ntwo", "With:\n2"]);
        assert_eq!(difference(old, "one<br>three"), ["Without:\ntwo"]);
        assert_eq!(difference(old, "one<br><b>two</b><br>three"), ["Only how the text looks"]);
        let link = |to: &str| format!(r#"<a href="https://example.com/{to}">here</a>"#);
        assert_eq!(
            difference(&link("a"), &link("b")),
            ["Without:\nhere (https://example.com/a)", "With:\nhere (https://example.com/b)"]
        );
        let long = cut(&"x".repeat(MOST_SHOWN + 7));
        assert!(long.ends_with("…\n(7 more characters are not shown here)"));
    }

    #[test]
    fn nothing_can_hide_the_rest_of_a_line() {
        assert_eq!(quoted("a\0b\nc\u{202e}d"), "“a�b c�d”");
    }
}
