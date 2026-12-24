//! Turns what an agent wants to do with links, comments, files and folders into edits.

use std::path::Path;
use std::time::Duration;

use model::{
    CommentId, Edit, FolderId, LinkId, LinkKind, NewFolder, SyncState, TaskId,
    dates_input::read_duration,
};

use super::Said;
use super::args::Args;
use super::deleted::went_along_with;
use super::draft::Draft;
use super::query::read_people;
use super::show::{LINK_KINDS, read_folder, read_word};
use super::tasks::MOST;
use super::text::{is_same, read_comment};

/// Wrike takes changes to a comment only this long after it was written.
const CHANGE_WITHIN: i64 = 5 * 60;
const REACHED_WITHIN: Duration = Duration::from_secs(5);

pub(super) async fn delete_tasks(draft: &mut Draft<'_>, mut args: Args) -> Said<()> {
    let ids: Vec<TaskId> = args.needed_ids("ids", MOST)?.into_iter().map(TaskId).collect();
    args.done()?;
    draft.load(&ids).await?;
    ids.into_iter().try_for_each(|id| draft.push(Edit::DeleteTask(id)))
}

/// Whether they may be restored is decided with all other rules.
pub(super) fn restore_tasks(draft: &mut Draft<'_>, mut args: Args) -> Said<()> {
    let ids = args.needed_ids("ids", MOST)?;
    args.done()?;
    for change in draft.sight.host.changes_of(draft.sight.client.id) {
        for (id, title) in change.deleted {
            // The latest change comes first.
            draft.known.gone.entry(id).or_insert(title);
        }
    }
    for id in &ids {
        if let Some(top) = went_along_with(draft.sight, TaskId(*id)) {
            return Err(format!(
                "You have deleted task {id} only together with task {}, which it was below. \
                 Restore that one, and this one comes back too.",
                top.0
            ));
        }
    }
    ids.into_iter().try_for_each(|id| draft.push(Edit::RestoreTask(TaskId(id))))
}

pub(super) async fn change_links(draft: &mut Draft<'_>, mut args: Args) -> Said<()> {
    if !["add", "change", "remove"].iter().any(|part| args.has(part)) {
        return Err("Give links to add, to change or to remove.".to_owned());
    }
    if args.has("remove") {
        for mut link in args.needed_objects("remove", MOST)? {
            let id = find_link(draft, &mut link).await?;
            link.done()?;
            draft.push(Edit::RemoveLink(id))?;
        }
    }
    if args.has("change") {
        for mut link in args.needed_objects("change", MOST)? {
            let id = find_link(draft, &mut link).await?;
            let before = draft.known.links.get(&id).copied();
            let before = before.ok_or("There is no such link.")?;
            let kind = read_kind(&mut link)?.unwrap_or(before.kind);
            let lag = read_lag(&mut link)?.unwrap_or(before.lag);
            link.done()?;
            if (kind, lag) != (before.kind, before.lag) {
                draft.push(Edit::ChangeLink { link: id, kind, lag })?;
            }
        }
    }
    if args.has("add") {
        for mut link in args.needed_objects("add", MOST)? {
            let predecessor = TaskId(link.needed_id("first")?);
            let successor = TaskId(link.needed_id("then")?);
            let kind = read_kind(&mut link)?.unwrap_or_default();
            let lag = read_lag(&mut link)?.unwrap_or_default();
            link.done()?;
            draft.load(&[predecessor, successor]).await?;
            draft.push(Edit::AddLink { predecessor, successor, kind, lag })?;
        }
    }
    args.done()
}

async fn find_link(draft: &mut Draft<'_>, args: &mut Args) -> Said<LinkId> {
    let task = TaskId(args.needed_id("task")?);
    let id = LinkId(args.needed_id("link")?);
    draft.detail(task).await?;
    let is_there = draft
        .known
        .links
        .get(&id)
        .is_some_and(|link| link.predecessor == task || link.successor == task);
    is_there.then_some(id).ok_or_else(|| format!("Task {} has no link {}.", task.0, id.0))
}

fn read_kind(args: &mut Args) -> Said<Option<LinkKind>> {
    let text = args.text("kind")?;
    text.map(|text| read_word("kind", &text, &LINK_KINDS)).transpose()
}

/// Working minutes. A minus lets the second begin earlier.
fn read_lag(args: &mut Args) -> Said<Option<i64>> {
    let Some(text) = args.text("lag")? else { return Ok(None) };
    let (sign, rest) = match text.trim().strip_prefix('-') {
        Some(rest) => (-1, rest),
        None => (1, text.trim()),
    };
    let minutes = read_duration(rest).map_err(|error| format!("lag “{text}”: {error}"))?;
    Ok(Some(sign * minutes))
}

pub(super) async fn add_comment(draft: &mut Draft<'_>, mut args: Args) -> Said<()> {
    let task = TaskId(args.needed_id("task")?);
    let text = args.needed_text("text")?;
    let mention = read_people(draft.sight, &args.list("mention")?)?;
    let answers = args.id("answers")?.map(CommentId);
    args.done()?;
    draft.load(&[task]).await?;
    let mut reply_to = None;
    if let Some(id) = answers {
        draft.detail(task).await?;
        let known = draft.known.comments.get(&id).filter(|(of, _)| *of == task);
        let (_, comment) = known.ok_or_else(|| no_comment(task, id))?;
        // A thread has only one level.
        reply_to = Some(comment.reply_to.unwrap_or(id));
    }
    let markup = read_comment(&draft.sight.catalog, &text, "", &mention)?;
    draft.push(Edit::AddComment { task, markup, reply_to })
}

fn no_comment(task: TaskId, id: CommentId) -> String {
    format!("Task {} has no comment {} that you may see.", task.0, id.0)
}

pub(super) async fn change_comment(draft: &mut Draft<'_>, mut args: Args) -> Said<()> {
    let (task, id, before) = own_comment(draft, &mut args).await?;
    let text = args.needed_text("text")?;
    let mention = read_people(draft.sight, &args.list("mention")?)?;
    args.done()?;
    let age = draft.sight.now.timestamp().as_second() - before.created.as_second();
    if before.sync == SyncState::Synced && age >= CHANGE_WITHIN {
        return Err(format!(
            "Wrike lets comments be changed for five minutes only. Comment {} is older. Write \
             another one on task {}.",
            id.0, task.0
        ));
    }
    let markup = read_comment(&draft.sight.catalog, &text, &before.markup, &mention)?;
    if is_same(&markup, &before.markup) {
        return Ok(());
    }
    draft.push(Edit::ChangeComment { comment: id, markup })
}

pub(super) async fn delete_comment(draft: &mut Draft<'_>, mut args: Args) -> Said<()> {
    let (_, id, _) = own_comment(draft, &mut args).await?;
    args.done()?;
    draft.push(Edit::DeleteComment(id))
}

async fn own_comment(
    draft: &mut Draft<'_>,
    args: &mut Args,
) -> Said<(TaskId, CommentId, model::Comment)> {
    let task = TaskId(args.needed_id("task")?);
    let id = CommentId(args.needed_id("comment")?);
    draft.detail(task).await?;
    let known = draft.known.comments.get(&id).filter(|(of, _)| *of == task);
    let (_, comment) = known.ok_or_else(|| no_comment(task, id))?;
    if comment.author.is_none() || comment.author != draft.sight.catalog.me {
        return Err(format!("Comment {} is not by the user, so it has to stay.", id.0));
    }
    Ok((task, id, comment.clone()))
}

pub(super) async fn attach_file(draft: &mut Draft<'_>, mut args: Args) -> Said<()> {
    let task = TaskId(args.needed_id("task")?);
    let path = args.needed_text("path")?;
    args.done()?;
    draft.load(&[task]).await?;
    if !Path::new(&path).is_absolute() {
        return Err("path has to be a whole path that begins with a slash.".to_owned());
    }
    // The user is asked about the file that is meant in the end, whatever a link is called.
    let look = async {
        let path = tokio::fs::canonicalize(&path).await?;
        tokio::fs::metadata(&path).await.map(|about| (path, about))
    };
    // A network drive that is gone never answers, and nothing else can change meanwhile.
    let found = tokio::time::timeout(REACHED_WITHIN, look).await;
    let found = found.map_err(|_| "This file cannot be reached now.")?;
    let (path, about) = found.map_err(|error| format!("This file cannot be read: {error}."))?;
    if !about.is_file() {
        return Err("This is not a file.".to_owned());
    }
    draft.push(Edit::AddAttachment { task, path })
}

pub(super) fn create_folder(draft: &mut Draft<'_>, mut args: Args) -> Said<()> {
    let title = args.needed_text("title")?;
    let parent = args.take("parent").ok_or("parent is missing.")?;
    let parent = read_folder(draft.sight, &parent)?;
    args.done()?;
    draft.push(Edit::CreateFolder(NewFolder { title: title.trim().to_owned(), parent }))
}

pub(super) fn rename_folder(draft: &mut Draft<'_>, mut args: Args) -> Said<()> {
    let folder = needed_folder(draft, &mut args)?;
    let title = args.needed_text("title")?.trim().to_owned();
    args.done()?;
    let before = draft.sight.catalog.folders.get(&folder);
    if before.is_some_and(|folder| folder.title == title) {
        return Ok(());
    }
    draft.push(Edit::RenameFolder(folder, title))
}

pub(super) fn delete_folder(draft: &mut Draft<'_>, mut args: Args) -> Said<()> {
    let folder = needed_folder(draft, &mut args)?;
    args.done()?;
    draft.push(Edit::DeleteFolder(folder))
}

fn needed_folder(draft: &Draft<'_>, args: &mut Args) -> Said<FolderId> {
    let folder = args.take("folder").ok_or("folder is missing.")?;
    read_folder(draft.sight, &folder)
}

pub(super) fn restore_folder(draft: &mut Draft<'_>, mut args: Args) -> Said<()> {
    let folder = FolderId(args.needed_id("folder")?);
    args.done()?;
    for change in draft.sight.host.changes_of(draft.sight.client.id) {
        for (id, title) in change.deleted_folders {
            draft.known.gone_folders.entry(id).or_insert(title);
        }
    }
    draft.push(Edit::RestoreFolder(folder))
}
