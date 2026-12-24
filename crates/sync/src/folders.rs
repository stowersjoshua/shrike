//! Reading folders, projects and spaces.

use std::collections::{BTreeMap, BTreeSet};

use api::request::FolderScope;
use api::wire;
use api::{Id, Page, Request};
use jiff::{SignedDuration, Timestamp};
use model::{EditId, FolderId, Scope};
use store::{Entity, RequestNo, Store};

use crate::folder_looks::Search;
use crate::job::What;
use crate::walk::{earlier, folder_query, long_ago};
use crate::{Engine, MINUTE, Ms, Result, SECOND, Setback};

const OVERLAP: SignedDuration = SignedDuration::from_secs(120);
/// How long after a change a list can still lack it.
const LAG: Ms = 2 * MINUTE;

#[derive(Debug, Default)]
pub(crate) struct Folders {
    check: Option<Check>,
    walk: Option<Walk>,
    /// Rows of the last checks. They come again because of the overlap, and a list of all folders
    /// that is on its way may be older.
    seen: BTreeMap<Id, Seen>,
    pub search: Option<Search>,
    /// When the last one began.
    pub searched_at: Option<Ms>,
    /// How often the search failed for each edit.
    pub failures: BTreeMap<EditId, Setback>,
    /// When Wrike last confirmed an edit of a folder. The clock on the wall has no say in this.
    pub written: BTreeMap<FolderId, Ms>,
    /// Folders that Wrike did not show when asked for them, and when that was first.
    pub missing: BTreeMap<FolderId, Ms>,
    /// How often in a row Wrike did not say which tasks are in a folder.
    pub refusals: BTreeMap<FolderId, u32>,
}

/// What a list of folders has shown.
#[derive(Debug, Default)]
pub(crate) struct Told {
    /// A folder came or went.
    pub is_different: bool,
    /// Folders whose rows left before our own last write to them.
    pub too_old: Vec<Id>,
}

#[derive(Clone, Debug)]
struct Seen {
    folder: wire::Folder,
    /// When it was asked for.
    asked: Ms,
    no: RequestNo,
}

/// One look at the folders that changed lately.
#[derive(Clone, Debug)]
struct Check {
    since: Timestamp,
    token: Option<String>,
    newest: Option<Timestamp>,
    began: Ms,
}

/// A walk through all folders.
#[derive(Debug, Default)]
struct Walk {
    began: Ms,
    /// The number of its first request.
    first: Option<RequestNo>,
    token: Option<String>,
    pages: u32,
    listed: Vec<Seen>,
    /// The list is read a second time, because the first one may have skipped a folder.
    is_second: bool,
}

impl Folders {
    pub fn is_checking(&self) -> bool {
        self.check.is_some()
    }

    pub fn is_walking(&self) -> bool {
        self.walk.is_some()
    }

    pub fn restart(&mut self, all: bool) {
        if all {
            self.walk = None;
        } else {
            self.check = None;
        }
    }
}

fn is_deleted(folder: &wire::Folder) -> bool {
    folder.scope.as_ref().is_some_and(wire::ItemScope::is_deleted)
}

impl Engine {
    pub(crate) fn folders_request(&mut self, all: bool) -> Request {
        if all && self.folders.walk.is_none() {
            // This list answers what was wished for so far, also at this very moment.
            for ((what, _), at) in &mut self.wished_at {
                if *what == What::AllFolders {
                    *at = (*at).min(self.now - 1);
                }
            }
        }
        let (since, token) = if all {
            let start = Walk { began: self.now, ..Walk::default() };
            (long_ago(), self.folders.walk.get_or_insert(start).token.clone())
        } else {
            let since = self.marks.folders.map_or_else(long_ago, |at| earlier(at, OVERLAP));
            let start = Check { since, token: None, newest: None, began: self.now };
            let check = self.folders.check.get_or_insert(start);
            (check.since, check.token.clone())
        };
        let query = folder_query(since, token, self.options.page_size);
        Request::ListFolders { scope: FolderScope::Account, query }
    }

    pub(crate) fn take_changed_folders(
        &mut self,
        store: &mut Store,
        page: Page<wire::Folder>,
        (asked, no): (Ms, RequestNo),
    ) -> Result<()> {
        let Some(mut check) = self.folders.check.take() else { return Ok(()) };
        check.newest = check.newest.max(newest(&page.items));
        check.token = page.next_page_token;
        if check.token.is_some() {
            self.folders.check = Some(check);
        } else {
            self.marks.folders = self.marks.folders.max(check.newest);
            self.finish_round(What::Folders, check.began);
        }

        let mut news = Vec::new();
        for folder in page.items {
            let seen = Seen { folder: folder.clone(), asked, no };
            let old = self.folders.seen.insert(folder.id.clone(), seen);
            if old.is_none_or(|old| old.folder != folder) {
                news.push(folder);
            }
        }
        if !news.is_empty() {
            let rows: Vec<_> = news.iter().map(|folder| (folder, no)).collect();
            let told = self.take_folders(store, &rows, None)?;
            if told.is_different {
                // What came or went along with it is not always reported.
                self.hurry(What::AllFolders, 0);
            }
            for id in &told.too_old {
                // The same row counts next time.
                self.folders.seen.remove(id);
                self.hurry(What::Folders, 2 * SECOND);
            }
        }
        let needed = self.marks.folders.map(|at| earlier(at, OVERLAP));
        let began = self.folders.walk.as_ref().map(|walk| walk.began - LAG);
        self.folders.seen.retain(|_, seen| {
            seen.folder.updated_date >= needed || began.is_some_and(|began| seen.asked >= began)
        });
        Ok(())
    }

    pub(crate) fn take_all_folders(
        &mut self,
        store: &mut Store,
        page: Page<wire::Folder>,
        (asked, no): (Ms, RequestNo),
    ) -> Result<()> {
        let Some(mut walk) = self.folders.walk.take() else { return Ok(()) };
        walk.pages += 1;
        walk.listed.extend(page.items.into_iter().map(|folder| Seen { folder, asked, no }));
        let first = *walk.first.get_or_insert(no);
        walk.token = page.next_page_token;
        if walk.token.is_some() {
            self.folders.walk = Some(walk);
            return Ok(());
        }
        let view = store.view();
        let mut listed = BTreeSet::new();
        for folder in &walk.listed {
            listed.extend(view.folder_by_remote(&folder.folder.id)?);
        }
        let mut is_missing = false;
        // Not in the list, but perhaps only because lists lag behind.
        let mut is_late = false;
        for known in view.folders_here()?.into_iter().filter(|known| !listed.contains(known)) {
            is_missing = true;
            is_late |= self.is_new_change(store, known)?;
        }
        if walk.pages > 1 && is_missing && !walk.is_second {
            // Pages are offsets into a living list, so a folder can slip through once.
            walk.is_second = true;
            walk.pages = 0;
            self.folders.walk = Some(walk);
            return Ok(());
        }
        if self.marks.folders.is_none() {
            let times = walk.listed.iter().filter_map(|seen| seen.folder.updated_date);
            self.marks.folders = times.max().or_else(|| Some(long_ago()));
        }
        // The second list is the newer one.
        let mut last: BTreeMap<Id, Seen> = BTreeMap::new();
        for seen in walk.listed {
            last.insert(seen.folder.id.clone(), seen);
        }
        // While the list was read, a check may have brought something newer.
        let mut is_old = false;
        for (id, seen) in &self.folders.seen {
            let is_newer = match last.get(id) {
                Some(listed) => {
                    let age = |seen: &Seen| (seen.folder.updated_date, seen.asked);
                    seen.folder != listed.folder && age(seen) > age(listed)
                }
                None => seen.asked >= walk.began - LAG,
            };
            if is_newer {
                last.insert(id.clone(), seen.clone());
                is_old = true;
            }
        }
        // First, because what is wished for now has to wait, and not what led to this list.
        self.finish_round(What::AllFolders, walk.began);
        if is_old || is_late {
            // The rest of the list may be old as well.
            self.hurry(What::AllFolders, MINUTE);
        }
        let rows: Vec<_> = last.values().map(|seen| (&seen.folder, seen.no)).collect();
        let told = self.take_folders(store, &rows, (!is_late).then_some(first))?;
        if !told.too_old.is_empty() {
            self.hurry(What::AllFolders, MINUTE);
        }
        self.tidy_reads();
        // No space contains these, so no scan would notice that one is gone.
        self.probe_loose(&store.view())
    }

    /// Takes in rows, each with the number of its request. `complete` is the number of the first
    /// request if these are all the folders there are.
    pub(crate) fn take_folders(
        &mut self,
        store: &mut Store,
        folders: &[(&wire::Folder, RequestNo)],
        complete: Option<RequestNo>,
    ) -> Result<Told> {
        let view = store.view();
        let catalog = view.catalog()?;
        let mut alive = BTreeSet::new();
        let mut going: BTreeSet<FolderId> = BTreeSet::new();
        let mut new = BTreeSet::new();
        for (folder, _) in folders {
            let known = view.folder_by_remote(&folder.id)?;
            let shown = known.filter(|id| catalog.folders.contains_key(id));
            if is_deleted(folder) {
                going.extend(shown);
                continue;
            }
            alive.extend(known);
            let is_real = !matches!(folder.scope, Some(wire::ItemScope::WsRoot));
            // One that the user has deleted is not shown, but if that is not done yet, we know it.
            let is_known = known.map_or(Ok(false), |id| view.is_folder_here(id))?;
            if shown.is_none() && is_real && !is_known {
                new.insert(folder.id.clone());
            }
            let is_new_space =
                folder.space == Some(true) && shown.is_none_or(|id| !catalog.spaces.contains(&id));
            if is_new_space {
                self.hurry(What::Reference, MINUTE);
            }
        }
        if complete.is_some() {
            for folder in catalog.folders.keys().filter(|id| !alive.contains(id)) {
                // Wrike does not have the user's own new folders yet.
                if view.is_folder_here(*folder)? {
                    going.insert(*folder);
                }
            }
        }
        // Its tasks went to the recycle bin, stayed in other places or are hidden from us now.
        let mut affected = BTreeSet::new();
        for folder in &going {
            for task in view.tasks(Scope::Folder(*folder))?.tasks {
                affected.extend(view.remote_id(Entity::Task(task.id))?);
            }
        }
        let is_different = !going.is_empty() || !new.is_empty();
        let too_old = self.write(store, |engine, tx| {
            let too_old = tx.apply_folder_rows(folders, complete)?;
            engine.marks.probe.extend(affected);
            if engine.marks.first.done {
                // It may have existed before, somewhere that we do not see.
                engine.marks.new_folders.extend(new);
            }
            Ok(too_old)
        })?;
        Ok(Told { is_different, too_old })
    }
}

fn newest(folders: &[wire::Folder]) -> Option<Timestamp> {
    folders.iter().filter_map(|folder| folder.updated_date).max()
}
