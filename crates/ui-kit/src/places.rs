//! Walking the folder graph. Folders can have several parents, and the graph can have cycles.

use std::collections::HashSet;

use model::{Catalog, Folder, FolderId, FolderKind};

/// The folders above `folder`, outermost first, along the first parent of each.
pub fn ancestors(catalog: &Catalog, folder: FolderId) -> Vec<FolderId> {
    let mut path = Vec::new();
    let mut seen = HashSet::from([folder]);
    let mut at = folder;
    while let Some(parent) = catalog
        .folders
        .get(&at)
        .and_then(|f| f.parents.iter().find(|p| catalog.folders.contains_key(p)).copied())
    {
        if !seen.insert(parent) {
            break;
        }
        path.push(parent);
        at = parent;
    }
    path.reverse();
    path
}

/// "Field Robotics / Programs", without the folder itself. Empty for a space.
pub fn location(catalog: &Catalog, folder: FolderId) -> String {
    let titles: Vec<_> = ancestors(catalog, folder)
        .iter()
        .filter_map(|id| catalog.folders.get(id))
        .map(|folder| folder.title.as_str())
        .collect();
    titles.join(" / ")
}

/// Child folders in display order, leaving out any that is already in `path`, the chain of
/// folders from the root to `folder` itself. That is what keeps a cycle from looping.
pub fn children<'a>(catalog: &'a Catalog, folder: FolderId, path: &[FolderId]) -> Vec<&'a Folder> {
    let Some(folder) = catalog.folders.get(&folder) else { return Vec::new() };
    let mut seen = HashSet::new();
    folder
        .children
        .iter()
        .filter(|id| !path.contains(id) && seen.insert(**id))
        .filter_map(|id| catalog.folders.get(id))
        .collect()
}

/// Whether it is a space, which can only be renamed or deleted in Wrike.
pub fn is_space(catalog: &Catalog, folder: FolderId) -> bool {
    let kind = catalog.folders.get(&folder).map(|folder| &folder.kind);
    kind == Some(&FolderKind::Space) || catalog.spaces.contains(&folder)
}

/// "Field Robotics / Programs / Harbor Drone", with the folder itself.
pub fn path(catalog: &Catalog, folder: FolderId) -> String {
    let title = catalog.folders.get(&folder).map_or("", |folder| folder.title.as_str());
    let above = location(catalog, folder);
    if above.is_empty() { title.to_owned() } else { format!("{above} / {title}") }
}

/// Icon for a folder of this kind.
pub fn icon(kind: &FolderKind) -> &'static str {
    match kind {
        FolderKind::Space => "space-symbolic",
        FolderKind::Folder => "folder-symbolic",
        FolderKind::Project { .. } => "project-symbolic",
    }
}

#[cfg(test)]
#[expect(non_snake_case, reason = "capability tests are named cap_<capability>__<criterion>")]
mod tests {
    use super::*;

    fn catalog(edges: &[(i64, &[i64])]) -> Catalog {
        let mut catalog = Catalog::default();
        for (id, children) in edges {
            let parents = edges.iter().filter(|(_, c)| c.contains(id)).map(|(p, _)| FolderId(*p));
            catalog.folders.insert(
                FolderId(*id),
                Folder {
                    id: FolderId(*id),
                    title: format!("F{id}"),
                    kind: FolderKind::Folder,
                    parents: parents.collect(),
                    children: children.iter().copied().map(FolderId).collect(),
                    workflow: None,
                    columns: Vec::new(),
                    permalink: None,
                },
            );
        }
        catalog
    }

    #[test]
    fn cap_navigation__tree_lists_a_folder_under_each_parent() {
        let catalog = catalog(&[(1, &[3]), (2, &[3]), (3, &[])]);
        for parent in [FolderId(1), FolderId(2)] {
            let found = children(&catalog, parent, &[parent]);
            assert_eq!(found.iter().map(|f| f.id).collect::<Vec<_>>(), [FolderId(3)]);
        }
    }

    #[test]
    fn cap_navigation__outside_folders_are_roots_like_spaces() {
        // Folder 9 is known only as a parent, as the account's own root is.
        let mut catalog = catalog(&[(1, &[2]), (2, &[]), (3, &[4]), (4, &[]), (5, &[])]);
        catalog.spaces = vec![FolderId(1)];
        for (id, title) in [(3, "tides"), (5, "Boats")] {
            let folder = catalog.folders.get_mut(&FolderId(id)).unwrap();
            folder.title = title.to_owned();
            folder.parents = vec![FolderId(9)];
        }
        assert_eq!(catalog.outside(), [FolderId(5), FolderId(3)]);
    }

    #[test]
    fn cap_navigation__tree_does_not_loop() {
        let catalog = catalog(&[(1, &[2]), (2, &[3]), (3, &[1])]);
        let path = [FolderId(1), FolderId(2), FolderId(3)];
        assert!(children(&catalog, FolderId(3), &path).is_empty());
        assert_eq!(ancestors(&catalog, FolderId(1)).len(), 2);
        assert_eq!(location(&catalog, FolderId(1)), "F2 / F3");
    }
}
