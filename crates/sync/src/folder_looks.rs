//! Reading folders for the edits that wait for them.
//!
//! Whether Wrike can filter folders by our mark is not certain. So a folder whose creation got no
//! answer is searched for in the list of all folders, where the store recognizes the mark. If the
//! list does not tell the marks, the folders that could be ours are read by id.

use std::collections::BTreeSet;
use std::sync::Arc;

use api::request::{FolderScope, MAX_PAGE_SIZE, TaskListField, TaskQuery, TaskScope};
use api::{Id, Page, Request, wire};
use jiff::{SignedDuration, Timestamp};
use model::{Edit, EditId, FolderId};
use store::{Entity, Intent, IntentState, RequestNo, Store};

use crate::folders::Folders;
use crate::job::{Flight, Found, Job, Subject, Want, What};
use crate::line::Line;
use crate::same::same_title;
use crate::walk::{earlier, folder_query, long_ago};
use crate::{Engine, MINUTE, Ms, Priority, Result, SECOND};

/// For this long after a change, an answer can still be from before it.
const LAG: SignedDuration = SignedDuration::from_secs(120);

/// A folder that was made this long before its edit can still be the one that the edit made, because
/// somebody may have set the clock of the computer in between.
const CLOCK_ERROR: SignedDuration = SignedDuration::from_hours(24);

/// New folders leave one after the other, so without a network their answers are lost one after the
/// other as well. This gives the next search more of them to look for.
const BETWEEN_SEARCHES: Ms = 20 * SECOND;

/// A folder that Wrike does not show may only seem to be gone. It counts after a second look, not
/// earlier than this after the first one.
const SECOND_LOOK: Ms = MINUTE;
/// After this long, the look counts as a first one again.
const FORGOTTEN: Ms = 30 * MINUTE;

/// The search for folders that may have been created. One reading of the list answers for all of
/// them, or else a few lost answers would make us read the whole list again and again.
#[derive(Debug, Default)]
pub(crate) struct Search {
    /// When the first request left. The answer counts from then.
    began: Ms,
    /// The edits that had no answer at that time. Later ones need another search.
    edits: BTreeSet<EditId>,
    token: Option<String>,
    pages: u32,
    is_second: bool,
    /// Folders without any marks, each with the edits that could have made it.
    alike: Vec<(Id, BTreeSet<EditId>)>,
    /// The one of them that is being read.
    asked: Option<Id>,
    /// The list was read to its end, and those are read by id now.
    is_reading: bool,
    /// These could have made a folder whose marks Wrike does not tell even alone, or that it lists
    /// but does not show.
    unclear: BTreeSet<EditId>,
}

impl Search {
    /// The edits that could have made the folder that was just read by id. It is done with.
    fn makers_of_asked(&mut self) -> BTreeSet<EditId> {
        let asked = self.asked.take();
        let at = self.alike.iter().position(|(id, _)| Some(id) == asked.as_ref());
        at.map(|at| self.alike.remove(at).1).unwrap_or_default()
    }

    /// Leaves out edits that do not wait for this any more, and the folders that only they could
    /// have made.
    fn keep(&mut self, waits: impl Fn(EditId) -> bool) {
        self.edits.retain(|edit| waits(*edit));
        self.alike.retain(|(_, makers)| !makers.is_disjoint(&self.edits));
    }
}

impl Folders {
    /// When a search can begin or go on.
    pub fn next_search(&self) -> Ms {
        let last = self.searched_at.filter(|_| self.search.is_none());
        last.map_or(0, |last| last + BETWEEN_SEARCHES)
    }

    pub fn forget_search(&mut self) {
        self.search = None;
    }

    pub fn forget_settled(&mut self, line: &Line) {
        // Also those that are up to the user now. If one cannot be found, others must not wait.
        let waits = |edit| line.get(edit).is_some_and(|edit| edit.state.is_live());
        if let Some(search) = &mut self.search {
            search.keep(waits);
        }
        self.search.take_if(|search| search.edits.is_empty());
        self.failures.retain(|edit, _| waits(*edit));
    }

    /// Goes on with the next folder if Wrike does not show the one that was read by id, although it
    /// was in the list. Returns false if the search was not that far.
    pub fn skip_unreadable(&mut self) -> bool {
        match &mut self.search {
            Some(search) if search.is_reading => {
                let makers = search.makers_of_asked();
                search.unclear.extend(makers);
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
    /// One search answers for all new folders, but not at any time.
    pub(crate) fn want_search(&mut self, wants: &mut Vec<Want>) {
        let at = self.folders.next_search();
        if at <= self.now {
            wants.push(Want { priority: Priority::Write, job: Job::CreatedFolders });
        } else {
            self.wake_at(at);
        }
    }

    pub(crate) fn search_request(&mut self) -> Request {
        if self.folders.search.is_none() {
            self.folders.searched_at = Some(self.now);
        }
        let search = self.folders.search.get_or_insert_with(|| {
            // One that waits can have been away before, if the user tries again. One that is on its
            // way can arrive after the list was read, so it does not count yet.
            let is_lost = |edit: &&Arc<Intent>| match edit.state {
                IntentState::Uncertain => true,
                IntentState::Queued => self.push.notes.sent.contains_key(&edit.id),
                _ => false,
            };
            let all = self.push.line.all();
            let new = all.filter(|edit| matches!(edit.edit, Edit::CreateFolder(_)));
            let edits = new.filter(is_lost).map(|edit| edit.id).collect();
            Search { began: self.now, edits, ..Search::default() }
        });
        if let Some((id, _)) = search.alike.last().filter(|_| search.is_reading) {
            search.asked = Some(id.clone());
            return Request::GetFolders { ids: vec![id.clone()], fields: Vec::new() };
        }
        let query = folder_query(long_ago(), search.token.clone(), self.options.page_size);
        Request::ListFolders { scope: FolderScope::Account, query }
    }

    pub(crate) fn take_search(
        &mut self,
        store: &mut Store,
        page: Page<wire::Folder>,
        (asked, no): (Ms, RequestNo),
    ) -> Result<()> {
        let Some(mut search) = self.folders.search.take() else { return Ok(()) };
        // The store recognizes the marks and settles the edits.
        let rows: Vec<_> = page.items.iter().map(|folder| (folder, no)).collect();
        self.take_folders(store, &rows, None)?;
        if search.is_reading {
            let makers = search.makers_of_asked();
            if page.items.iter().any(|folder| folder.metadata.is_none()) {
                search.unclear.extend(makers);
            }
        }
        let mut intents = Vec::new();
        for edit in &search.edits {
            intents.push(store.view().intent(*edit)?);
        }
        intents.retain(|intent| intent.state.is_live());
        search.keep(|edit| intents.iter().any(|intent| intent.id == edit));
        if search.edits.is_empty() {
            return Ok(());
        }
        if !search.is_reading {
            search.pages += 1;
            search.token = page.next_page_token;
            for folder in page.items.into_iter().filter(|folder| folder.metadata.is_none()) {
                let mut makers = BTreeSet::new();
                for intent in &intents {
                    if self.can_be(store, intent, &folder)? {
                        makers.insert(intent.id);
                    }
                }
                match search.alike.iter_mut().find(|(id, _)| *id == folder.id) {
                    Some((_, known)) => known.extend(makers),
                    None if makers.is_empty() => {}
                    None => search.alike.push((folder.id, makers)),
                }
            }
            if search.token.is_none() && search.pages > 1 && !search.is_second {
                // Pages are offsets into a living list, so a folder can slip through once.
                (search.pages, search.is_second) = (0, true);
                self.folders.search = Some(search);
                return Ok(());
            }
            search.is_reading = search.token.is_none();
        }
        if !search.is_reading || !search.alike.is_empty() {
            self.folders.search = Some(search);
            return Ok(());
        }
        for edit in search.edits {
            let is_unclear = search.unclear.contains(&edit);
            let found = if is_unclear { Found::Unclear } else { Found::Gone };
            self.saw(Subject::Created(edit), search.began.min(asked), found);
        }
        Ok(())
    }

    /// Counts it for each edit that waits for the search. How long one of them has waited says
    /// nothing about the others.
    pub(crate) fn search_failed(&mut self) {
        for edit in self.folders.search.iter().flat_map(|search| &search.edits) {
            let failures = self.folders.failures.entry(*edit).or_default();
            failures.again(self.now, self.network.well_at, 0, None);
        }
    }

    pub(crate) fn search_went_well(&mut self) {
        for edit in self.folders.search.iter().flat_map(|search| &search.edits) {
            self.folders.failures.remove(edit);
        }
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
