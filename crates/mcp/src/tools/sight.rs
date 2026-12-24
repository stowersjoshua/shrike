//! What an agent sees. Every tool reads through this, so what is hidden cannot slip into an answer.

use std::collections::{HashMap, HashSet};
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};

use jiff::civil::Date;
use jiff::{Timestamp, ZonedDateTime};
use model::query::Context;
use model::{
    Backend, BackendError, Catalog, FieldId, FolderId, Link, Scope, SnapshotId, Task, TaskDetail,
    TaskId,
};
use tokio::sync::OnceCell;

use super::Said;
use super::args::Named;
use super::places::{Place, Places};
use crate::access::Access;
use crate::book::Client;
use crate::host::Host;

/// Everything that one call needs. Made anew for each, so that it never decides by old rules.
pub(super) struct Sight {
    pub host: Host,
    pub client: Client,
    pub catalog: Arc<Catalog>,
    pub now: ZonedDateTime,
    /// The current data, or that of a snapshot.
    data: Arc<dyn Backend>,
    /// Only for a snapshot: the current data, which decides what may be seen.
    present: Option<Box<Sight>>,
    /// `None` for all.
    folders: Option<HashSet<FolderId>>,
    /// All tasks that this agent sees. Only for one that does not see everything: there, whatever
    /// is not in here does not exist.
    known: OnceCell<HashMap<TaskId, Task>>,
    /// Those that turned out to be the user's although no scope has them; see
    /// [`elsewhere`](Self::elsewhere).
    besides: Mutex<HashSet<TaskId>>,
}

/// Tasks and the links between them.
#[derive(Debug, Default)]
pub(super) struct Found {
    pub tasks: Vec<Task>,
    pub links: Vec<Link>,
}

impl Sight {
    pub fn new(host: &Host, client: Client) -> Self {
        let data = host.backend().clone();
        let catalog = data.catalog();
        let folders = client.access.folders.as_deref().map(|roots| below(&catalog, roots));
        Self {
            host: host.clone(),
            now: host.now(),
            client,
            catalog,
            data,
            present: None,
            folders,
            known: OnceCell::new(),
            besides: Mutex::default(),
        }
    }

    /// How things were in a snapshot, as far as the agent sees them now. What is not there any
    /// more is judged by where it was then.
    pub async fn past(&self, id: i64) -> Said<Self> {
        let data = self.host.backend().open_snapshot(SnapshotId(id)).await;
        let data = data.map_err(|error| match error {
            BackendError::NotFound => {
                format!("There is no snapshot {id}. list_snapshots tells which there are.")
            }
            error => sorry(&error),
        })?;
        let present = Self::new(&self.host, self.client.clone());
        let catalog = data.catalog();
        let folders = self.access().folders.as_deref().map(|roots| {
            let mut folders = below(&catalog, roots);
            folders
                .retain(|id| present.sees_folder(*id) || !present.catalog.folders.contains_key(id));
            folders
        });
        Ok(Self {
            host: self.host.clone(),
            now: self.now.clone(),
            client: self.client.clone(),
            catalog,
            data,
            present: Some(Box::new(present)),
            folders,
            known: OnceCell::new(),
            besides: Mutex::default(),
        })
    }

    /// When the snapshot was taken that this looks at.
    pub fn taken(&self) -> Option<Timestamp> {
        self.present.as_ref().and_then(|_| self.data.sync_status().last_success)
    }

    /// See [`Backend::was_synced`].
    pub async fn was_synced(&self) -> Said<bool> {
        self.data.was_synced().await.map_err(|error| sorry(&error))
    }

    pub fn access(&self) -> &Access {
        &self.client.access
    }

    pub fn backend(&self) -> &Arc<dyn Backend> {
        &self.data
    }

    pub fn today(&self) -> Date {
        self.now.date()
    }

    pub fn context(&self) -> Context<'_> {
        Context {
            catalog: &self.catalog,
            today: self.now.date(),
            zone: self.now.time_zone(),
            first_weekday: self.host.first_weekday(),
        }
    }

    /// Whether there are tasks or folders that this agent must not hear of.
    pub fn is_limited(&self) -> bool {
        self.access().folders.is_some() || self.access().only_mine
    }

    /// The topmost folders, in the order of the window.
    pub fn roots(&self) -> Vec<FolderId> {
        match &self.access().folders {
            Some(chosen) => {
                let mut roots: Vec<FolderId> = Vec::new();
                for id in chosen.iter().filter(|id| self.sees_folder(**id)) {
                    if !roots.contains(id) {
                        roots.push(*id);
                    }
                }
                roots
            }
            None => {
                let mut roots = self.catalog.spaces.clone();
                roots.extend(self.catalog.outside());
                roots.retain(|id| self.sees_folder(*id));
                roots
            }
        }
    }

    pub fn sees_folder(&self, id: FolderId) -> bool {
        self.catalog.folders.contains_key(&id)
            && self.folders.as_ref().is_none_or(|folders| folders.contains(&id))
    }

    pub fn folder(&self, id: FolderId) -> Said<FolderId> {
        match self.sees_folder(id) {
            true => Ok(id),
            false => Err(format!("There is no folder {} that you may see.", id.0)),
        }
    }

    /// Such as "Field Robotics / Harbor Drone", without folders above that are hidden.
    pub fn path(&self, folder: FolderId) -> String {
        let mut path = Vec::new();
        let mut next = Some(folder);
        while let Some(id) = next
            && !path.contains(&id)
        {
            path.push(id);
            let parents = self.catalog.folders.get(&id).map(|folder| folder.parents.as_slice());
            next = parents.unwrap_or_default().iter().copied().find(|id| self.sees_folder(*id));
        }
        let titles = path.iter().rev().filter_map(|id| self.catalog.folders.get(id));
        titles.map(|folder| folder.title.as_str()).collect::<Vec<_>>().join(" / ")
    }

    /// Whether a folder has no tasks here because it is only in spaces that the user does not keep
    /// on this computer. That is not the same as having none.
    pub fn is_left_out(&self, folder: FolderId) -> bool {
        is_left_out(&self.catalog, folder)
    }

    /// The spaces that an agent sees but that have no tasks here.
    pub fn left_out(&self) -> Vec<String> {
        let spaces = self.catalog.spaces.iter().copied();
        let spaces = spaces.filter(|id| self.sees_folder(*id) && self.is_left_out(*id));
        spaces.map(|id| self.path(id)).collect()
    }

    pub fn sees_task(&self, id: TaskId) -> bool {
        !self.is_limited()
            || self.known.get().is_some_and(|known| known.contains_key(&id))
            || self.besides.lock().unwrap_or_else(PoisonError::into_inner).contains(&id)
    }

    fn is_mine(&self, task: &Task) -> bool {
        self.catalog.me.is_some_and(|me| task.assignees.contains(&me))
    }

    /// Loads what [`sees_task`](Self::sees_task) looks at, if there are limits.
    async fn know(&self) -> Said<()> {
        if self.is_limited() {
            self.known.get_or_try_init(async || self.gather().await.map(by_id)).await?;
        }
        Ok(())
    }

    /// Takes out what the agent does not see in the current data, unless it was deleted, by itself
    /// or with all that it was below.
    ///
    /// Boxed, because the same functions gather the current data and that of a snapshot.
    fn hide<'a>(
        &'a self,
        mut found: Vec<Task>,
        present: &'a Self,
    ) -> Pin<Box<dyn Future<Output = Said<Vec<Task>>> + Send + 'a>> {
        Box::pin(async move {
            let ids: Vec<TaskId> = found.iter().map(|task| task.id).collect();
            let seen = present.some(&ids).await?;
            let hidden: Vec<TaskId> = ids.into_iter().filter(|id| !seen.contains_key(id)).collect();
            let places = Places::new(&self.data, &present.data, &present.catalog);
            let places = places.of(&hidden).await?;
            found.retain(|task| {
                seen.contains_key(&task.id)
                    || matches!(places.get(&task.id), Some(Place::Deleted(_)))
            });
            Ok(found)
        })
    }

    /// Takes out where a task also is, if that is hidden. Otherwise sorting, grouping and filtering
    /// would tell.
    fn reduce(&self, task: &mut Task) {
        if self.is_limited() {
            task.folders.retain(|id| self.sees_folder(*id));
            task.parents.retain(|id| self.sees_task(*id));
        }
    }

    /// One of the user's tasks that no scope has: a finished one in a folder that is not shared
    /// with them. Only for an agent that may see it.
    async fn elsewhere(&self, id: TaskId) -> Said<Option<TaskDetail>> {
        if !self.looks_elsewhere() {
            return Ok(None);
        }
        match self.backend().detail(id).await {
            Ok(detail) => {
                self.meet(&detail.task);
                Ok(Some(detail).filter(|detail| self.is_mine(&detail.task)))
            }
            Err(BackendError::NotFound) => Ok(None),
            Err(error) => Err(sorry(&error)),
        }
    }

    fn looks_elsewhere(&self) -> bool {
        self.access().only_mine && self.access().folders.is_none() && self.present.is_none()
    }

    /// Remembers a task that [`elsewhere`](Self::elsewhere) is about.
    fn meet(&self, task: &Task) {
        if self.looks_elsewhere() && self.is_mine(task) {
            self.besides.lock().unwrap_or_else(PoisonError::into_inner).insert(task.id);
        }
    }

    async fn gather(&self) -> Said<Vec<Task>> {
        let mut found = self.gather_with_links().await?.tasks;
        if self.access().only_mine {
            found.retain(|task| self.is_mine(task));
        }
        if let Some(present) = &self.present {
            found = self.hide(found, present).await?;
        }
        Ok(found)
    }

    async fn gather_with_links(&self) -> Said<Found> {
        let mut scopes: Vec<Scope> = self.roots().into_iter().map(Scope::Folder).collect();
        if self.access().folders.is_none() {
            // Has tasks in folders that are not shared with the user.
            scopes.push(Scope::MyWork);
        }
        let (mut tasks, mut links) = (HashSet::new(), HashSet::new());
        let mut found = Found::default();
        for scope in scopes {
            let set = self.backend().tasks(scope).await.map_err(|error| sorry(&error))?;
            found.tasks.extend(set.tasks.into_iter().filter(|task| tasks.insert(task.id)));
            found.links.extend(set.links.into_iter().filter(|link| links.insert(link.id)));
        }
        Ok(found)
    }

    /// Everything in a folder and below it, or everything there is.
    pub async fn tasks(&self, folder: Option<FolderId>) -> Said<Found> {
        self.know().await?;
        let mut found = match folder {
            Some(folder) => {
                let scope = Scope::Folder(self.folder(folder)?);
                let set = self.backend().tasks(scope).await.map_err(|error| sorry(&error))?;
                Found { tasks: set.tasks, links: set.links }
            }
            None => self.gather_with_links().await?,
        };
        found.tasks.retain(|task| self.sees_task(task.id));
        found.tasks.iter_mut().for_each(|task| self.reduce(task));
        found.links.retain(|link| self.sees_link(link));
        Ok(found)
    }

    pub fn sees_link(&self, link: &Link) -> bool {
        self.sees_task(link.predecessor) && self.sees_task(link.successor)
    }

    /// Those of the tasks that exist, as far as this agent may know.
    pub async fn some(&self, ids: &[TaskId]) -> Said<HashMap<TaskId, Task>> {
        let mut some = self.listed(ids).await?;
        if self.looks_elsewhere() {
            for id in ids {
                if !some.contains_key(id)
                    && let Some(mut detail) = self.elsewhere(*id).await?
                {
                    self.reduce(&mut detail.task);
                    some.insert(*id, detail.task);
                }
            }
        }
        Ok(some)
    }

    /// Like [`some`](Self::some), but of a limited agent only what [`tasks`](Self::tasks) has. That
    /// is fast, however many there are.
    pub async fn listed(&self, ids: &[TaskId]) -> Said<HashMap<TaskId, Task>> {
        self.know().await?;
        if let Some(known) = self.known.get() {
            let mut some: HashMap<TaskId, Task> =
                ids.iter().filter_map(|id| Some((*id, known.get(id)?.clone()))).collect();
            some.values_mut().for_each(|task| self.reduce(task));
            return Ok(some);
        }
        let mut found = HashMap::new();
        let mut left = ids.to_vec();
        for root in self.roots() {
            if left.is_empty() {
                break;
            }
            let patch = self.backend().patch(Scope::Folder(root), left).await;
            let patch = patch.map_err(|error| sorry(&error))?;
            left = patch.absent;
            found.extend(patch.present.into_iter().map(|task| (task.id, task)));
        }
        for id in left {
            // It can be in a folder that the user does not see.
            match self.backend().detail(id).await {
                Ok(detail) => drop(found.insert(id, detail.task)),
                Err(BackendError::NotFound) => {}
                Err(error) => return Err(sorry(&error)),
            }
        }
        Ok(found)
    }

    /// Everything about a task that this agent may know.
    pub async fn detail(&self, id: TaskId) -> Said<TaskDetail> {
        self.know().await?;
        if !self.sees_task(id) && self.elsewhere(id).await?.is_none() {
            return Err(no_task(id));
        }
        let mut detail = self.backend().detail(id).await.map_err(|error| match error {
            BackendError::NotFound => no_task(id),
            error => sorry(&error),
        })?;
        let access = self.access();
        // What belongs to it can be such a task as well.
        let linked = detail.links.iter().map(|(_, task)| task);
        detail.subtasks.iter().chain(&detail.parents).chain(linked).for_each(|t| self.meet(t));
        detail.subtasks.retain(|task| self.sees_task(task.id));
        detail.parents.retain(|task| self.sees_task(task.id));
        detail.links.retain(|(link, _)| self.sees_link(link));
        self.reduce(&mut detail.task);
        detail.subtasks.iter_mut().for_each(|task| self.reduce(task));
        detail.parents.iter_mut().for_each(|task| self.reduce(task));
        detail.links.iter_mut().for_each(|(_, task)| self.reduce(task));
        if !access.descriptions {
            detail.description.clear();
        }
        if !access.comments {
            detail.comments.clear();
        }
        if !access.files {
            detail.attachments.clear();
        }
        Ok(detail)
    }

    /// Those of the tasks whose description is not known here, so that an empty one means nothing.
    pub async fn unread(&self, ids: &[TaskId]) -> Said<HashSet<TaskId>> {
        let unread = self.data.unread(ids.to_vec()).await.map_err(|error| sorry(&error))?;
        Ok(unread.into_iter().collect())
    }

    /// The tasks that this agent may change, of those that it sees.
    pub async fn within_reach(&self, ids: &[TaskId]) -> Said<HashSet<TaskId>> {
        let mut seen = self.some(ids).await?;
        if self.access().change_only_mine {
            seen.retain(|_, task| self.is_mine(task));
        }
        let Some(roots) = &self.access().change_folders else {
            return Ok(seen.into_keys().collect());
        };
        let mut reached = HashSet::new();
        for root in roots.iter().filter(|id| self.catalog.folders.contains_key(id)) {
            let ids = seen.keys().copied().collect();
            let patch = self.backend().patch(Scope::Folder(*root), ids).await;
            let patch = patch.map_err(|error| sorry(&error))?;
            reached.extend(patch.present.into_iter().map(|task| task.id));
        }
        Ok(reached)
    }

    /// The folders that this agent may change and put tasks into. `None` for all that it sees.
    pub fn reached_folders(&self) -> Option<HashSet<FolderId>> {
        let roots = self.access().change_folders.as_deref()?;
        Some(below(&self.catalog, roots))
    }

    pub fn people(&self) -> Vec<Named<'_>> {
        let people = self.catalog.contacts.values();
        sorted(people.map(|person| Named { id: person.id.0, name: &person.name }))
    }

    pub fn folders(&self) -> Vec<Named<'_>> {
        let folders = self.catalog.folders.values().filter(|folder| self.sees_folder(folder.id));
        sorted(folders.map(|folder| Named { id: folder.id.0, name: &folder.title }))
    }

    /// Nothing if the agent may not see custom fields.
    pub fn fields(&self) -> Vec<Named<'_>> {
        let fields = self.catalog.fields.values().filter(|_| self.access().fields);
        sorted(fields.map(|field| Named { id: field.id.0, name: &field.title }))
    }

    pub fn field(&self, id: FieldId) -> Option<&model::Field> {
        self.catalog.fields.get(&id).filter(|_| self.access().fields)
    }
}

fn by_id(tasks: Vec<Task>) -> HashMap<TaskId, Task> {
    tasks.into_iter().map(|task| (task.id, task)).collect()
}

fn sorted<'a>(all: impl Iterator<Item = Named<'a>>) -> Vec<Named<'a>> {
    let mut all: Vec<Named<'a>> = all.collect();
    all.sort_by_key(|named| named.id);
    all
}

/// See [`Sight::is_left_out`].
pub(super) fn is_left_out(catalog: &Catalog, folder: FolderId) -> bool {
    let mut seen = HashSet::new();
    let mut open = vec![folder];
    let mut is_in_a_space = false;
    while let Some(id) = open.pop() {
        if catalog.synced.contains(&id) {
            return false;
        }
        is_in_a_space |= catalog.spaces.contains(&id);
        if let Some(folder) = catalog.folders.get(&id).filter(|_| seen.insert(id)) {
            open.extend(&folder.parents);
        }
    }
    is_in_a_space
}

fn below(catalog: &Catalog, roots: &[FolderId]) -> HashSet<FolderId> {
    roots.iter().flat_map(|root| catalog.folders_under(*root)).collect()
}

/// The same words for one that is hidden and one that does not exist.
pub(super) fn no_task(id: TaskId) -> String {
    format!("There is no task {} that you may see. It may have been deleted.", id.0)
}

/// What to tell an agent when the backend refuses.
pub(super) fn sorry(error: &BackendError) -> String {
    match error {
        BackendError::NotFound => {
            "Something that this names does not exist any more. Read it again.".to_owned()
        }
        BackendError::Invalid(why) => why.clone(),
        BackendError::Offline => {
            "This needs Wrike, which cannot be reached now. Try again later.".to_owned()
        }
        BackendError::Storage(_) => {
            "Shrike could not read or save its data. Ask the user to look at Shrike.".to_owned()
        }
    }
}
