//! Lists of folders.

use api::request::{FolderQuery, FolderScope};
use api::wire::ItemScope;
use api::{Id, NetError, Page, Reply};

use super::{Reader, is_link_to, within};
use crate::world::{FolderRow, Kind, invalid};

impl Reader<'_> {
    pub(super) fn folders(
        &self,
        scope: &FolderScope,
        query: &FolderQuery,
    ) -> Result<Reply, NetError> {
        let world = self.world;
        let base = match scope {
            FolderScope::Account => None,
            FolderScope::Space(id) => {
                self.check_space(Some(id))?;
                Some(id)
            }
            FolderScope::Folder(id) => {
                world.check(Kind::Folder, id, self.quirks)?;
                Some(id)
            }
        };
        let base =
            base.and_then(|id| world.folders.get(id)).and_then(|row| self.listed_folder(row));
        if let Some(base) = base {
            self.readable_folder(base)?;
            if matches!(scope, FolderScope::Folder(_)) && query.deleted.is_some() {
                return Err(invalid("Parameter 'deleted' is not allowed here"));
            }
        }
        let mut rows: Vec<&FolderRow> = match (base, query.descendants) {
            (Some(base), Some(false)) => {
                base.children.iter().filter_map(|id| world.folders.get(id)).collect()
            }
            (Some(base), _) => {
                let below = self.folders_below(base, true);
                world.folders.iter().filter(|row| self.is_marked(&below, &row.id)).collect()
            }
            (None, Some(false)) => {
                let root = world.folders.get(&world.root).into_iter();
                root.filter_map(|row| self.listed_folder(row))
                    .flat_map(|row| &row.children)
                    .filter_map(|id| world.folders.get(id))
                    .collect()
            }
            (None, _) => world.folders.iter().collect(),
        };
        rows = rows.into_iter().filter_map(|row| self.listed_folder(row)).collect();
        if !self.quirks.subtree_lists_itself {
            rows.retain(|row| base.is_none_or(|base| base.id != row.id));
        }
        rows.retain(|row| {
            query.deleted.is_none_or(|wanted| row.is_deleted() == wanted)
                && self.sees_folder(&row.id)
        });
        if query.is_tree() {
            return Ok(Reply::FolderTree(
                rows.into_iter().map(|row| world.folder_node(row)).collect(),
            ));
        }
        let title = query.title.as_deref().map(str::to_lowercase);
        rows.retain(|row| {
            !matches!(row.scope, ItemScope::WsRoot | ItemScope::RbRoot)
                && query.project.is_none_or(|wanted| row.project.is_some() == wanted)
                && query.updated_date.is_none_or(|range| within(Some(row.updated), range))
                && title.as_ref().is_none_or(|title| row.title.to_lowercase().contains(title))
                && query.permalink.as_ref().is_none_or(|link| is_link_to(link, row.number))
        });
        let page = self.page(rows, query.page_size, query.next_page_token.as_deref())?;
        let folder = |row| world.listed_folder(row, &query.fields, self.quirks);
        Ok(Reply::Folders(Page {
            items: page.items.into_iter().map(folder).collect(),
            next_page_token: page.next_page_token,
        }))
    }

    /// Marks, by place, the folder and, if asked, all folders below it.
    pub(super) fn folders_below(&self, base: &FolderRow, descendants: bool) -> Vec<bool> {
        let folders = &self.world.folders;
        let mut marked = vec![false; folders.places()];
        let mut open = vec![&base.id];
        while let Some(id) = open.pop() {
            let Some(place) = folders.place(id) else { continue };
            if !std::mem::replace(&mut marked[place], true) && descendants {
                open.extend(folders.at(place).into_iter().flat_map(|row| &row.children));
            }
        }
        marked
    }

    pub(super) fn is_marked(&self, marked: &[bool], id: &Id) -> bool {
        self.world.folders.place(id).is_some_and(|place| marked[place])
    }
}
