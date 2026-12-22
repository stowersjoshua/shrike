//! Comparing all ids of a folder. This finds what Wrike does not report as a change: links,
//! moved folders, tasks that are erased or hidden from us.
//!
//! The account's root folder contains every task, also those outside of all spaces, so one scan of
//! it is enough. If the user left spaces out, it would name tasks that are not wanted here, and
//! an account may refuse to list it. Then each space is compared, and each folder that is in none.
//! That leaves tasks in no folder at all, which are read by id, see `probe_loose`.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use api::request::{SortOrder, TaskListField as Field, TaskQuery, TaskScope, TaskSort};
use api::wire;
use api::{Id, Page, Request};
use model::{Catalog, FolderId, Scope};
use store::{RequestNo, Store, View};

use crate::job::{Job, Want, What};
use crate::take::{From, differs};
use crate::walk::{earlier, list_fields};
use crate::{Activity, Engine, HOUR, MINUTE, Ms, Priority, Result};

/// How long the spaces are compared one by one until the root folder is tried again.
const NEXT_TRY: Ms = 6 * HOUR;

#[derive(Debug, Default)]
pub(crate) struct Scans {
    runs: BTreeMap<Id, Run>,
    /// When the folder on the screen is compared again.
    viewed_at: Ms,
    /// Folders that Wrike did not list, and when to try again.
    refused: BTreeMap<Id, Ms>,
}

/// What is asked for besides the ids, and stored.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Rows {
    /// Only what Wrike does not report as a change.
    Links,
    /// The first load has not reached these tasks yet. Their descriptions come after it.
    Tasks,
    /// The folder is new to us, and no other list will ever name its old tasks.
    TasksWithText,
}

#[derive(Debug)]
struct Run {
    token: Option<String>,
    pages: i64,
    rows: Rows,
    listed: HashSet<Id>,
}

impl Scans {
    /// Starts the next scan of a folder from its first page.
    pub fn forget(&mut self, folder: &Id) {
        self.runs.remove(folder);
        self.refused.remove(folder);
    }

    pub fn view_changed(&mut self) {
        self.viewed_at = 0;
    }
}

impl Engine {
    pub(crate) fn want_viewed_scan(
        &mut self,
        view: &View<'_>,
        wants: &mut Vec<Want>,
    ) -> Result<()> {
        let Some(Scope::Folder(folder)) = self.scope else { return Ok(()) };
        if self.activity != Activity::Active {
            return Ok(());
        }
        let Some(id) = view.remote_folder(folder)? else { return Ok(()) };
        let at = self.scans.viewed_at.max(self.scans.refused.get(&id).copied().unwrap_or(0));
        if at > self.now && !self.scans.runs.contains_key(&id) {
            self.wake_at(at);
            return Ok(());
        }
        wants.push(Want { priority: Priority::Visible, job: Job::Scan(id) });
        Ok(())
    }

    pub(crate) fn want_scans(&mut self, view: &View<'_>, wants: &mut Vec<Want>) -> Result<()> {
        let mut due: BTreeSet<Id> = self.scans.runs.keys().cloned().collect();
        let hour = if self.activity == Activity::Active { HOUR } else { 6 * HOUR };
        for id in self.compared(view)? {
            match self.marks.scans.get(&id) {
                Some(last) => {
                    let at = self.ms_of(*last) + hour;
                    if at <= self.now {
                        due.insert(id);
                    } else {
                        self.wake_at(at);
                    }
                }
                None => _ = due.insert(id),
            }
        }
        let missing = &self.marks.new_folders | &self.marks.taken_back;
        for (ids, priority) in [(missing, Priority::Normal), (due, Priority::Background)] {
            for id in ids {
                let at = self.scans.refused.get(&id).copied().unwrap_or(0);
                if at > self.now {
                    self.wake_at(at);
                } else if wants.iter().all(|want| want.job != Job::Scan(id.clone())) {
                    wants.push(Want { priority, job: Job::Scan(id) });
                }
            }
        }
        Ok(())
    }

    /// The folders whose scans together find every task that the user wants.
    fn compared(&self, view: &View<'_>) -> Result<Vec<Id>> {
        let root = view.root_folder()?.filter(|_| self.marks.left_out.is_empty());
        let lists_all = root.as_ref().is_some_and(|root| self.lists(root));
        let mut found: Vec<Id> = root.into_iter().collect();
        if lists_all {
            return Ok(found);
        }
        let catalog = view.catalog()?;
        for folder in &catalog.synced {
            found.extend(view.remote_folder(*folder)?);
        }
        for folder in catalog.folders.values() {
            if is_outside(&catalog, folder.id) {
                found.extend(view.remote_folder(folder.id)?);
            }
        }
        Ok(found)
    }

    /// Whether Wrike answers when it is asked for the tasks of a folder.
    fn lists(&self, folder: &Id) -> bool {
        self.scans.refused.get(folder).is_none_or(|until| *until <= self.now)
    }

    /// The list of everything may be too long for Wrike. Then shorter ones have to do.
    pub(crate) fn scan_failed(&mut self, view: &View<'_>, folder: &Id) -> Result<()> {
        let key = Job::Scan(folder.clone());
        let fails = self.troubles.get(&key).is_some_and(|setback| setback.count >= 3);
        if fails && view.root_folder()?.as_ref() == Some(folder) {
            self.troubles.remove(&key);
            self.scans.runs.remove(folder);
            self.scans.refused.insert(folder.clone(), self.now + NEXT_TRY);
        }
        Ok(())
    }

    /// Whether one scan compares everything that there is.
    pub(crate) fn compares_all(&self, view: &View<'_>) -> Result<bool> {
        let root = view.root_folder()?.filter(|_| self.marks.left_out.is_empty());
        Ok(root.is_some_and(|root| self.lists(&root)))
    }

    pub(crate) fn scan_request(&mut self, folder: &Id) -> Request {
        let rows = if self.marks.new_folders.contains(folder) {
            Rows::TasksWithText
        } else if self.marks.first.done {
            Rows::Links
        } else {
            Rows::Tasks
        };
        let start = Run { token: None, pages: 0, rows, listed: HashSet::new() };
        let run = self.scans.runs.entry(folder.clone()).or_insert(start);
        let fields = match run.rows {
            Rows::Tasks => list_fields(false),
            Rows::TasksWithText => list_fields(true),
            Rows::Links => vec![
                Field::ParentIds,
                Field::SuperTaskIds,
                Field::DependencyIds,
                Field::AttachmentCount,
            ],
        };
        let page_size = match run.rows {
            Rows::TasksWithText => self.options.text_page_size,
            _ => self.options.page_size,
        };
        let query = TaskQuery {
            sub_tasks: true,
            // New tasks go to the end, so the pages before stay as they are.
            sort_field: Some(TaskSort::CreatedDate),
            sort_order: Some(SortOrder::Ascending),
            page_size: Some(page_size),
            next_page_token: run.token.clone(),
            fields,
            ..Default::default()
        };
        let scope = TaskScope::Folder { id: folder.clone(), descendants: true };
        Request::ListTasks { scope, query }
    }

    pub(crate) fn take_scan(
        &mut self,
        store: &mut Store,
        folder: &Id,
        page: Page<wire::Task>,
        asked: RequestNo,
    ) -> Result<()> {
        let Some(mut run) = self.scans.runs.remove(folder) else { return Ok(()) };
        run.pages += 1;
        run.token = page.next_page_token;
        let is_viewed = match self.scope {
            Some(Scope::Folder(id)) => store.view().remote_folder(id)?.as_ref() == Some(folder),
            _ => false,
        };
        self.write(store, |engine, tx| {
            if run.rows != Rows::Links {
                engine.take_tasks(tx, &page.items, asked, From::Load)?;
            } else {
                tx.apply_link_scan(&page.items, asked)?;
            }
            let mut doubtful: BTreeSet<Id> = BTreeSet::new();
            if engine.marks.first.done {
                let view = tx.view()?;
                doubtful.extend(view.outdated(&page.items)?);
                for task in &page.items {
                    if let Some(known) = view.task_by_remote(&task.id)?
                        && differs(&view, known, task)?
                    {
                        doubtful.insert(task.id.clone());
                    }
                }
            }
            run.listed.extend(page.items.into_iter().map(|task| task.id));
            let is_done = run.token.is_none();
            let root = tx.view()?.root_folder()?;
            let known =
                tx.view()?.folder_by_remote(folder)?.filter(|_| root.as_ref() != Some(folder));
            // A folder that is gone by now has nothing to compare with.
            let is_there = known.is_some() || root.as_ref() == Some(folder);
            if is_done && is_there {
                if engine.marks.first.done {
                    doubtful.extend(tx.not_listed(known, &run.listed)?);
                }
                engine.reads.known_links.extend(tx.view()?.known_links(known)?);
            }
            doubtful.retain(|id| !engine.reads.gave_up(id, engine.now));
            engine.marks.probe.extend(doubtful);
            if run.token.is_some() {
                engine.scans.runs.insert(folder.clone(), run);
                return Ok(());
            }
            if engine.marks.first.done {
                let wall = engine.wall;
                engine.marks.scans.insert(folder.clone(), wall);
                engine.marks.new_folders.remove(folder);
                engine.marks.taken_back.remove(folder);
            }
            if is_viewed {
                // Large folders take several requests, so they are compared less often.
                engine.scans.viewed_at = engine.now + MINUTE.max(20 * 1000 * run.pages);
            }
            Ok(())
        })
    }

    /// Wrike does not list this folder. Nothing is removed because of that.
    pub(crate) fn scan_refused(&mut self, view: &View<'_>, folder: &Id) -> Result<()> {
        let run = self.scans.runs.remove(folder);
        if view.root_folder()?.as_ref() == Some(folder) {
            // After the first page, only the token for the next one is too old.
            let is_token = run.is_some_and(|run| run.pages > 0);
            let wait = if is_token { 10 * MINUTE } else { NEXT_TRY };
            self.scans.refused.insert(folder.clone(), self.now + wait);
            return Ok(());
        }
        self.scans.refused.insert(folder.clone(), self.now + 10 * MINUTE);
        self.marks.new_folders.remove(folder);
        self.marks.taken_back.remove(folder);
        // If the folder is gone, the list of all folders tells.
        self.hurry(What::AllFolders, 10 * MINUTE);
        Ok(())
    }

    /// Makes scans due, unless they were done very recently.
    pub(crate) fn hurry_scans(&mut self, not_within: Ms) {
        let recent = earlier(self.wall, jiff::SignedDuration::from_millis(not_within));
        self.marks.scans.retain(|_, last| *last > recent);
        self.scans.view_changed();
        self.scans.refused.clear();
    }
}

/// Whether a folder is at the top although it is no space. Old accounts have such folders, and a
/// folder can be shared without what it is in.
pub(crate) fn is_outside(catalog: &Catalog, folder: FolderId) -> bool {
    let is_known = |id: &FolderId| catalog.folders.contains_key(id);
    !catalog.spaces.contains(&folder)
        && catalog.folders.get(&folder).is_some_and(|folder| !folder.parents.iter().any(is_known))
}
