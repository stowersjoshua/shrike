//! Reading folders for the edits that wait for them.
//!
//! Whether Wrike can filter folders by our mark is not certain. So a folder whose creation got no
//! answer is searched for in the list of all folders, where the store recognizes the mark. If the
//! list does not tell the marks, the folders that could be ours are read by id.

use std::collections::BTreeMap;

use api::request::{FolderScope, MAX_PAGE_SIZE, TaskListField, TaskQuery, TaskScope};
use api::{Id, Page, Request, wire};
use jiff::{SignedDuration, Timestamp};
use model::{Edit, EditId, FolderId};
use store::{Entity, Intent, RequestNo, Store};

use crate::folders::Folders;
use crate::job::{Flight, Found, Subject, What};
use crate::line::Line;
use crate::same::same_title;
use crate::walk::{earlier, folder_query, long_ago};
use crate::{Engine, MINUTE, Ms, Result, SECOND};

/// For this long after a change, an answer can still be from before it.
const LAG: SignedDuration = SignedDuration::from_secs(120);

/// A folder that was made this long before its edit can still be the one that the edit made, because
/// somebody may have set the clock of the computer in between.
const CLOCK_ERROR: SignedDuration = SignedDuration::from_hours(24);

/// A folder that Wrike does not show may only seem to be gone. It counts after a second look, not
/// earlier than this after the first one.
const SECOND_LOOK: Ms = MINUTE;
/// After this long, the look counts as a first one again.
const FORGOTTEN: Ms = 30 * MINUTE;

/// The search for a folder that may have been created.
#[derive(Debug, Default)]
pub(crate) struct Search {
    /// When the first request left. The answer counts from then.
    began: Ms,
    token: Option<String>,
    pages: u32,
    is_second: bool,
    /// Folders without any marks that could be the one.
    alike: Vec<Id>,
    /// The list was read to its end, and those are read by id now.
    is_reading: bool,
    /// Even alone, Wrike does not tell the marks of one of them.
    is_unclear: bool,
}

impl Folders {
    pub fn forget_search(&mut self, edit: EditId) {
        self.searches.remove(&edit);
    }

    pub fn forget_settled(&mut self, line: &Line) {
        self.searches.retain(|edit, _| line.contains(*edit));
    }

    /// Goes on with the next folder if the one that was read by id is gone. Returns false if the
    /// search was not that far.
    pub fn skip_unreadable(&mut self, edit: EditId) -> bool {
        match self.searches.get_mut(&edit) {
            Some(search) if search.is_reading => {
                search.alike.pop();
                true
            }
            _ => false,
        }
    }
}

pub(crate) fn folder_request(store: &Store, folder: FolderId) -> Result<Option<Request>> {
    let id = store.view().remote_folder(folder)?;
    Ok(id.map(|id| Request::GetFolders { ids: vec![id], fields: Vec::new() }))
}

/// Also asks for what is deeper down, in case that a folder in it is hidden from the user.
pub(crate) fn inside_request(store: &Store, folder: FolderId) -> Result<Option<Request>> {
    let Some(id) = store.view().remote_folder(folder)? else { return Ok(None) };
    let query = TaskQuery {
        sub_tasks: true,
        page_size: Some(MAX_PAGE_SIZE),
        fields: vec![TaskListField::ParentIds, TaskListField::SuperTaskIds],
        ..Default::default()
    };
    Ok(Some(Request::ListTasks { scope: TaskScope::Folder { id, descendants: true }, query }))
}

impl Engine {
    pub(crate) fn search_request(&mut self, edit: EditId) -> Request {
        let start = Search { began: self.now, ..Search::default() };
        let search = self.folders.searches.entry(edit).or_insert(start);
        if let Some(id) = search.alike.last().filter(|_| search.is_reading) {
            return Request::GetFolders { ids: vec![id.clone()], fields: Vec::new() };
        }
        let query = folder_query(long_ago(), search.token.clone(), self.options.page_size);
        Request::ListFolders { scope: FolderScope::Account, query }
    }

    pub(crate) fn take_search(
        &mut self,
        store: &mut Store,
        edit: EditId,
        page: Page<wire::Folder>,
        (asked, no): (Ms, RequestNo),
    ) -> Result<()> {
        let Some(mut search) = self.folders.searches.remove(&edit) else { return Ok(()) };
        // The store recognizes the mark and settles the edit.
        let rows: Vec<_> = page.items.iter().map(|folder| (folder, no)).collect();
        self.take_folders(store, &rows, None)?;
        let intent = store.view().intent(edit)?;
        if !intent.state.is_live() {
            return Ok(());
        }
        if search.is_reading {
            search.alike.pop();
            search.is_unclear |= page.items.iter().any(|folder| folder.metadata.is_none());
        } else {
            search.pages += 1;
            search.token = page.next_page_token;
            for folder in page.items.into_iter().filter(|folder| folder.metadata.is_none()) {
                if self.can_be(store, &intent, &folder)? && !search.alike.contains(&folder.id) {
                    search.alike.push(folder.id);
                }
            }
            if search.token.is_none() && search.pages > 1 && !search.is_second {
                // Pages are offsets into a living list, so a folder can slip through once.
                (search.pages, search.is_second) = (0, true);
                self.folders.searches.insert(edit, search);
                return Ok(());
            }
            search.is_reading = search.token.is_none();
        }
        if !search.is_reading || !search.alike.is_empty() {
            self.folders.searches.insert(edit, search);
            return Ok(());
        }
        let found = if search.is_unclear { Found::Unclear } else { Found::Gone };
        self.saw(Subject::Created(edit), search.began.min(asked), found);
        Ok(())
    }

    /// Whether a folder whose marks we do not know can be the one that an edit has made. Somebody
    /// may have renamed or moved it since.
    fn can_be(&self, store: &Store, create: &Intent, folder: &wire::Folder) -> Result<bool> {
        let Edit::CreateFolder(new) = &create.edit else { return Ok(false) };
        let view = store.view();
        if folder.title.as_deref().is_some_and(|title| same_title(title, &new.title))
            && folder
                .parent_ids
                .iter()
                .flatten()
                .any(|id| view.folder_by_remote(id).ok().flatten() == Some(new.parent))
        {
            return Ok(true);
        }
        // Both times are Wrike's, or as near to that as we know.
        let made = self.push.wrike_time(create.created).unwrap_or(create.created);
        Ok(folder.created_date.is_some_and(|at| at >= earlier(made, CLOCK_ERROR)))
    }

    pub(crate) fn take_one_folder(
        &mut self,
        store: &mut Store,
        id: FolderId,
        folders: Vec<wire::Folder>,
        (asked, no): (Ms, RequestNo),
    ) -> Result<()> {
        self.folders.missing.remove(&id);
        let rows: Vec<_> = folders.iter().map(|folder| (folder, no)).collect();
        let too_old = self.take_folders(store, &rows, None)?.too_old;
        let remote = store.view().remote_folder(id)?;
        let own = folders.into_iter().find(|folder| Some(&folder.id) == remote.as_ref());
        // One that left before our own last write is asked for again.
        if let Some(folder) = own.filter(|folder| !too_old.contains(&folder.id)) {
            self.saw(Subject::Folder(id), asked, Found::Folder(Box::new(folder)));
        }
        Ok(())
    }

    /// Wrike does not show a folder. If it was changed just now, that can be an answer from before
    /// it was made. And a single answer can be wrong. So it is asked for again.
    pub(crate) fn folder_missing(
        &mut self,
        store: &mut Store,
        folder: FolderId,
        flight: &Flight,
        no: RequestNo,
        message: String,
    ) -> Result<()> {
        if store.view().is_folder_here(folder)? {
            let first = self.folders.missing.entry(folder).or_insert(flight.at);
            if flight.at - *first > FORGOTTEN {
                *first = flight.at;
            }
            let is_first = flight.at - *first < SECOND_LOOK;
            if is_first || self.is_new_change(store, folder)? {
                self.set_back(&flight.job, Some(message));
                return Ok(());
            }
        }
        self.folders.missing.remove(&folder);
        self.write(store, |_, tx| tx.folder_gone(folder, no))?;
        self.saw(Subject::Folder(folder), flight.at, Found::Gone);
        Ok(())
    }

    /// Whether a folder was changed so lately that lists can still lack that.
    pub(crate) fn is_new_change(&self, store: &Store, folder: FolderId) -> Result<bool> {
        let written = self.folders.written.get(&folder);
        if written.is_some_and(|at| self.now - at <= 2 * MINUTE) {
            return Ok(true);
        }
        let now: Option<Timestamp> =
            self.push.wrike_time(self.wall).or_else(|| self.marks.wrike_time());
        let changed = store.view().folder_changed_at(folder)?;
        Ok(matches!((changed, now), (Some(at), Some(now)) if at >= earlier(now, LAG)))
    }

    pub(crate) fn take_inside(
        &mut self,
        store: &Store,
        folder: FolderId,
        tasks: Vec<wire::Task>,
        asked: Ms,
    ) -> Result<()> {
        self.folders.refusals.remove(&folder);
        let view = store.view();
        for row in &tasks {
            let known = view.task_by_remote(&row.id)?;
            if known.is_none() && !self.reads.gave_up(&row.id, self.now) {
                // Otherwise the user would look for it in vain.
                self.marks.probe.insert(row.id.clone());
            }
        }
        self.saw(Subject::Inside(folder), asked, Found::Tasks(tasks));
        Ok(())
    }

    /// Wrike has an edit now. What was read about the folders that it has to do with is old.
    pub(crate) fn folders_settled(&mut self, store: &Store, intent: &Intent) -> Result<()> {
        let is_folder = matches!(intent.entity, Entity::Folder(_));
        self.push.looks.retain(|subject, _| match subject {
            Subject::Inside(_) => false,
            Subject::Folder(_) => !is_folder,
            _ => true,
        });
        for name in &intent.names {
            if let Entity::Folder(folder) = name {
                self.push.made.insert(Subject::Inside(*folder), self.now);
            }
        }
        if let Entity::Folder(folder) = intent.entity {
            let now = self.now;
            self.folders.written.retain(|_, at| now - *at <= 2 * MINUTE);
            self.folders.written.insert(folder, now);
        }
        if let (Edit::RestoreFolder(_), Entity::Folder(folder)) = (&intent.edit, intent.entity) {
            // What was in it comes back as well.
            self.marks.new_folders.extend(store.view().remote_folder(folder)?);
            self.hurry(What::AllFolders, SECOND);
        }
        Ok(())
    }
}

pub(crate) type Searches = BTreeMap<EditId, Search>;
