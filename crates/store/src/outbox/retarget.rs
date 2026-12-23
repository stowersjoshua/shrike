//! Two things turned out to be one.

use model::{Edit, TaskId};

use crate::intent::Entity;

/// Replaces one id by another wherever an edit names it.
pub(crate) fn retarget(edit: &mut Edit, from: Entity, to: Entity) {
    match (from, to) {
        (Entity::Task(from), Entity::Task(to)) => {
            let swap = |id: &mut TaskId| {
                if *id == from {
                    *id = to;
                }
            };
            match edit {
                Edit::CreateTask(new) => {
                    new.parent.iter_mut().for_each(swap);
                    new.place.iter_mut().for_each(|(anchor, _)| swap(anchor));
                }
                Edit::DeleteTask(task)
                | Edit::RestoreTask(task)
                | Edit::SetTitle(task, _)
                | Edit::SetStatus(task, _)
                | Edit::SetImportance(task, _)
                | Edit::SetSchedule(task, _)
                | Edit::SetField(task, ..)
                | Edit::SetDescription(task, _)
                | Edit::AddAssignee(task, _)
                | Edit::RemoveAssignee(task, _)
                | Edit::AddFolder(task, _)
                | Edit::RemoveFolder(task, _)
                | Edit::AddComment { task, .. }
                | Edit::AddAttachment { task, .. } => swap(task),
                Edit::AddParent(a, b)
                | Edit::RemoveParent(a, b)
                | Edit::MoveNextTo { task: a, anchor: b, .. }
                | Edit::AddLink { predecessor: a, successor: b, .. } => {
                    swap(a);
                    swap(b);
                }
                Edit::ChangeLink { .. }
                | Edit::RemoveLink(_)
                | Edit::ChangeComment { .. }
                | Edit::DeleteComment(_)
                | Edit::CreateFolder(_)
                | Edit::RenameFolder(..)
                | Edit::DeleteFolder(_)
                | Edit::RestoreFolder(_) => {}
            }
        }
        (Entity::Folder(from), Entity::Folder(to)) => {
            if let Some(folder) = edit.named_folder_mut()
                && *folder == from
            {
                *folder = to;
            }
        }
        (Entity::Link(from), Entity::Link(to)) => {
            if let Edit::ChangeLink { link, .. } | Edit::RemoveLink(link) = edit
                && *link == from
            {
                *link = to;
            }
        }
        (Entity::Comment(from), Entity::Comment(to)) => match edit {
            Edit::ChangeComment { comment, .. } | Edit::DeleteComment(comment)
                if *comment == from =>
            {
                *comment = to;
            }
            Edit::AddComment { reply_to: Some(root), .. } if *root == from => *root = to,
            _ => {}
        },
        _ => {}
    }
}
