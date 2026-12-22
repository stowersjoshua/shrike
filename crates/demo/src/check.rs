//! Edits that make no sense are refused before they are stored.

use model::{BackendError, Catalog, ContactId, Edit, StatusId, TaskId, replay};

use crate::plan::Plan;

type Checked = Result<(), BackendError>;

fn invalid(text: impl Into<String>) -> Checked {
    Err(BackendError::Invalid(text.into()))
}

/// [`replay::check`] and whatever needs to know the other tasks and the catalog.
pub(crate) fn edit(plan: &Plan, edit: &Edit) -> Checked {
    let catalog = &plan.catalog;
    let folder = |id| if plan.has_folder(id) { Ok(()) } else { Err(BackendError::NotFound) };
    let find = |id: TaskId| {
        let record = plan.records.get(&id).filter(|record| !record.deleted);
        record.map(|record| &record.task).ok_or(BackendError::NotFound)
    };
    match edit {
        Edit::RestoreTask(task) if plan.records.contains_key(task) => {}
        _ => edit.task().map_or(Ok(()), |task| find(task).map(|_| ()))?,
    }
    replay::check(edit)?;
    match edit {
        Edit::CreateTask(new) => {
            new.folder.map_or(Ok(()), folder)?;
            new.parent.map_or(Ok(()), |id| find(id).map(|_| ()))?;
            new.status.map_or(Ok(()), |id| status(catalog, id))?;
            new.assignees.iter().try_for_each(|who| person(catalog, *who))
        }
        Edit::SetStatus(_, id) => status(catalog, *id),
        Edit::SetField(_, id, _) => match catalog.fields.get(id) {
            None => Err(BackendError::NotFound),
            Some(field) if field.read_only => {
                invalid(format!("“{}” cannot be changed.", field.title))
            }
            Some(_) => Ok(()),
        },
        Edit::AddAssignee(_, who) => person(catalog, *who),
        Edit::AddFolder(_, id) => folder(*id),
        Edit::AddParent(child, parent) => {
            find(*parent)?;
            if plan.below([*child]).contains(parent) {
                return invalid("A task cannot be its own subtask.");
            }
            Ok(())
        }
        Edit::MoveNextTo { anchor, .. } => find(*anchor).map(|_| ()),
        Edit::AddLink { predecessor, successor, kind, .. } => {
            let links: Vec<_> = plan.links.values().copied().collect();
            replay::check_link(&links, find(*predecessor)?, find(*successor)?, *kind)
        }
        Edit::AddAttachment { path, .. } if path.file_name().is_none() => {
            invalid("Choose a file to attach.")
        }
        Edit::DeleteFolder(id) => plan.check_empty(*id),
        Edit::RestoreFolder(id) => plan.bin.get(id).map_or(Ok(()), |old| plan.check_place(old)),
        Edit::CreateFolder(_) | Edit::RenameFolder(..) => replay::check_folder(catalog, edit, 0),
        _ => Ok(()),
    }
}

fn status(catalog: &Catalog, id: StatusId) -> Checked {
    catalog.statuses.get(&id).map(|_| ()).ok_or(BackendError::NotFound)
}

fn person(catalog: &Catalog, id: ContactId) -> Checked {
    match catalog.contacts.get(&id) {
        None => Err(BackendError::NotFound),
        Some(contact) if !contact.active => invalid(format!(
            "{} has left, so tasks can no longer be assigned to them.",
            contact.name
        )),
        Some(_) => Ok(()),
    }
}
