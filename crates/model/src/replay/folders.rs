//! What an edit does to a folder. The catalog has the rest: [`Catalog::put_folder`],
//! [`Catalog::rename_folder`] and [`Catalog::remove_folder`].

use super::invalid;
use crate::{BackendError, Catalog, Edit, Folder, FolderId, FolderKind, NewFolder};

/// The folder as it is until Wrike tells more about it.
pub fn create_folder(id: FolderId, new: &NewFolder) -> Folder {
    Folder {
        id,
        title: new.title.trim().to_owned(),
        kind: FolderKind::Folder,
        parents: vec![new.parent],
        children: Vec::new(),
        // Found through the parent; see `Catalog::workflow_of`.
        workflow: None,
        columns: Vec::new(),
        permalink: None,
    }
}

/// Refuses edits of folders that the ones known so far do not allow, with a message for the user.
///
/// `tasks` counts the tasks directly in the folder that the edit deletes, including new ones that
/// Wrike does not have yet. It does not matter for other edits. A backend that takes back the
/// creation of a folder asks this about its deletion, and one that has a server asks again with
/// what is in the folder there.
///
/// Whether there is a deleted folder to restore is not decided here.
pub fn check_folder(catalog: &Catalog, edit: &Edit, tasks: usize) -> Result<(), BackendError> {
    let find = |id: &FolderId| catalog.folders.get(id).ok_or(BackendError::NotFound);
    let is_space =
        |folder: &Folder| folder.kind == FolderKind::Space || catalog.spaces.contains(&folder.id);
    match edit {
        Edit::CreateFolder(new) => find(&new.parent).map(|_| ()),
        Edit::RenameFolder(id, _) if is_space(find(id)?) => {
            invalid("A space can only be renamed in Wrike.")
        }
        Edit::DeleteFolder(id) => {
            let folder = find(id)?;
            if is_space(folder) {
                return invalid("A space can only be deleted in Wrike.");
            }
            match contents(folder.children.len(), tasks) {
                Some(contents) => invalid(&format!("“{}” still has {contents}", folder.title)),
                None => Ok(()),
            }
        }
        _ => Ok(()),
    }
}

/// The end of a sentence about what is in a folder. `None` if it is empty.
fn contents(folders: usize, tasks: usize) -> Option<String> {
    let count = |n: usize, noun: &str| match n {
        0 => None,
        1 => Some(format!("1 {noun}")),
        _ => Some(format!("{n} {noun}s")),
    };
    let both: Vec<String> =
        [count(folders, "folder"), count(tasks, "task")].into_iter().flatten().collect();
    let them = if folders + tasks == 1 { "it" } else { "them" };
    (!both.is_empty())
        .then(|| format!("{} in it. Move or delete {them} first.", both.join(" and ")))
}
