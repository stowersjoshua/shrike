//! From what the user asked for to what happens.

use jiff::Timestamp;
use model::replay::{self, Context};
use model::{
    Attachment, AttachmentId, BackendError, Comment, CommentId, ContactId, Edit, FolderId, Link,
    LinkId, NewTask, SyncState, TaskId,
};

use crate::dataset::Record;
use crate::plan::{Op, Plan};

/// Assigns ids and positions, so that the edit can be replayed.
pub(super) fn resolve(
    plan: &Plan,
    next_id: &mut i64,
    edit: &Edit,
    who: Option<ContactId>,
    now: Timestamp,
) -> Result<Op, BackendError> {
    let mut new_id = || {
        *next_id += 1;
        *next_id
    };
    let link = |id: &LinkId| plan.links.get(id).copied().ok_or(BackendError::NotFound);
    let comment = |id: &CommentId| {
        let found = plan.records.values().find_map(|record| {
            let comment = record.comments.iter().find(|comment| comment.id == *id)?;
            Some((record.task.id, comment.clone()))
        });
        found.ok_or(BackendError::NotFound)
    };
    Ok(match edit {
        Edit::CreateTask(new) => {
            Op::Create(Box::new(new_record(plan, TaskId(new_id()), new, who, now)))
        }
        Edit::MoveNextTo { task, anchor, side } => {
            let rank = plan.rank_next_to(*task, *anchor, *side).ok_or(BackendError::NotFound)?;
            Op::Rank { task: *task, rank }
        }
        Edit::AddLink { predecessor, successor, kind, lag } => Op::PutLink(Link {
            id: LinkId(new_id()),
            predecessor: *predecessor,
            successor: *successor,
            kind: *kind,
            lag: *lag,
        }),
        Edit::ChangeLink { link: id, kind, lag } => {
            Op::PutLink(Link { kind: *kind, lag: *lag, ..link(id)? })
        }
        Edit::RemoveLink(id) => Op::DropLink(link(id)?.id),
        Edit::AddComment { task, markup, reply_to } => Op::PutComment {
            task: *task,
            comment: Comment {
                id: CommentId(new_id()),
                author: who,
                created: now,
                edited: false,
                markup: markup.clone(),
                reply_to: *reply_to,
                sync: SyncState::Pending,
            },
        },
        Edit::ChangeComment { comment: id, markup } => {
            let (task, old) = comment(id)?;
            Op::PutComment {
                task,
                comment: Comment { edited: true, markup: markup.clone(), ..old },
            }
        }
        Edit::DeleteComment(id) => {
            let (task, old) = comment(id)?;
            Op::DropComment { task, comment: old.id }
        }
        Edit::AddAttachment { task, path } => Op::PutAttachment {
            task: *task,
            attachment: Attachment {
                id: AttachmentId(new_id()),
                name: path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
                content_type: None,
                size: std::fs::metadata(path).ok().map(|file| file.len()),
                author: who,
                created: now,
                version: 1,
                sync: SyncState::Pending,
            },
        },
        Edit::CreateFolder(new) => {
            Op::PutFolder(Box::new(replay::create_folder(FolderId(new_id()), new)))
        }
        Edit::RenameFolder(id, title) => Op::RenameFolder(*id, title.trim().to_owned()),
        Edit::DeleteFolder(id) => Op::DropFolder(*id),
        Edit::RestoreFolder(id) => {
            let folder = plan.catalog.folders.get(id).or_else(|| plan.bin.get(id));
            Op::PutFolder(Box::new(folder.ok_or(BackendError::NotFound)?.clone()))
        }
        _ => Op::Task(edit.clone()),
    })
}

fn new_record(
    plan: &Plan,
    id: TaskId,
    new: &NewTask,
    who: Option<ContactId>,
    now: Timestamp,
) -> Record {
    let parent = new.parent.and_then(|parent| plan.task(parent));
    let rank = plan.rank_for_new(id, new.place);
    let context = Context { catalog: &plan.catalog, at: now, rank: Some(&rank) };
    let mut task = replay::create(id, new, parent, &context);
    task.author = who;
    Record { description: new.description.clone(), ..Record::new(task) }
}
