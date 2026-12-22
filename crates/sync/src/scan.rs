//! Comparing all ids of a folder. This finds what Wrike does not report as a change: links,
//! moved folders, tasks that are erased or hidden from us.

use std::collections::{BTreeMap, BTreeSet};

use api::request::{SortOrder, TaskListField as Field, TaskQuery, TaskScope, TaskSort};
use api::wire;
use api::{Id, Page, Request};
use model::Scope;
use store::{RequestNo, Store, View};

use crate::job::{Job, Want, What};
use crate::take::{From, differs};
use crate::walk::{earlier, list_fields};
use crate::{Activity, Engine, HOUR, MINUTE, Ms, Priority, Result};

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
    listed: Vec<wire::Task>,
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
        for space in &view.catalog()?.synced {
            let Some(id) = view.remote_folder(*space)? else { continue };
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

    pub(crate) fn scan_request(&mut self, folder: &Id) -> Request {
        let rows = if self.marks.new_folders.contains(folder) {
            Rows::TasksWithText
        } else if self.marks.first.done {
            Rows::Links
        } else {
            Rows::Tasks
        };
        let start = Run { token: None, pages: 0, rows, listed: Vec::new() };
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
            run.listed.extend(page.items.into_iter().map(|task| wire::Task {
                description: None,
                custom_fields: None,
                ..task
            }));
            if run.token.is_some() {
                engine.scans.runs.insert(folder.clone(), run);
                return Ok(());
            }
            if let Some(id) = tx.view()?.folder_by_remote(folder)? {
                let mut doubtful: BTreeSet<Id> = BTreeSet::new();
                if engine.marks.first.done {
                    let diff = tx.compare_scan(id, &run.listed)?;
                    doubtful.extend(diff.fetch);
                    doubtful.extend(diff.missing.into_iter().map(|(_, id)| id));
                }
                let view = tx.view()?;
                for task in &run.listed {
                    if let Some(known) = view.task_by_remote(&task.id)?
                        && engine.marks.first.done
                        && differs(&view, known, task)?
                    {
                        doubtful.insert(task.id.clone());
                    }
                }
                doubtful.retain(|id| !engine.reads.gave_up(id, engine.now));
                engine.marks.probe.extend(doubtful);
                engine.reads.known_links.extend(view.known_links(Scope::Folder(id))?);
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
    pub(crate) fn scan_refused(&mut self, folder: &Id) {
        self.scans.runs.remove(folder);
        self.scans.refused.insert(folder.clone(), self.now + 10 * MINUTE);
        self.marks.new_folders.remove(folder);
        self.marks.taken_back.remove(folder);
        // If the folder is gone, the list of all folders tells.
        self.hurry(What::AllFolders, 10 * MINUTE);
    }

    /// Makes scans due, unless they were done very recently.
    pub(crate) fn hurry_scans(&mut self, not_within: Ms) {
        let recent = earlier(self.wall, jiff::SignedDuration::from_millis(not_within));
        self.marks.scans.retain(|_, last| *last > recent);
        self.scans.view_changed();
        self.scans.refused.clear();
    }
}
