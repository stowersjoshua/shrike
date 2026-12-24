//! Where the tasks of a snapshot are now. Looks at everything, also at what an agent does not see,
//! so whoever asks decides what of the answer may be told.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use model::{Backend, BackendError, Catalog, FolderId, Scope, Task, TaskId};
use tokio::sync::Mutex;

use super::Said;
use super::sight::{is_left_out, sorry};

/// So few are looked up one by one.
const FEW: usize = 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Place {
    /// In a folder, below such a task, or outside of all folders. A task above it that is only not
    /// shared with the user is a place as well.
    Here,
    /// In the recycle bin, or on its way there because all that it is below was deleted. This is
    /// what has to be restored: the task, or one above it.
    Deleted(TaskId),
    /// Its space is not kept on this computer any more, so nobody here knows.
    LeftOut,
    /// Deleted for good, or not shared with the user any more.
    Gone,
}

/// What is known about a task without those above it.
#[derive(Debug, Default)]
struct Node {
    is_here: bool,
    /// Whether it is still known, though perhaps nowhere.
    is_known: bool,
    is_in_bin: bool,
    is_left_out: bool,
    /// Now, or if it is not known any more, in the snapshot. Empty if it does not matter, because
    /// the task has a folder that is there.
    parents: Vec<TaskId>,
}

pub(super) struct Places {
    then: Arc<dyn Backend>,
    now: Arc<dyn Backend>,
    catalog: Arc<Catalog>,
    nodes: Mutex<HashMap<TaskId, Node>>,
}

impl Places {
    pub fn new(then: &Arc<dyn Backend>, now: &Arc<dyn Backend>, catalog: &Arc<Catalog>) -> Self {
        Self {
            then: then.clone(),
            now: now.clone(),
            catalog: catalog.clone(),
            nodes: Mutex::default(),
        }
    }

    pub async fn of(&self, ids: &[TaskId]) -> Said<HashMap<TaskId, Place>> {
        let mut nodes = self.nodes.lock().await;
        let mut open: Vec<TaskId> =
            ids.iter().copied().filter(|id| !nodes.contains_key(id)).collect();
        // Rows of the snapshot that are known already.
        let mut rows = HashMap::new();
        if open.len() > FEW {
            for id in in_view(&self.now, &open).await?.into_keys() {
                nodes.insert(id, Node { is_here: true, ..Node::default() });
            }
            open.retain(|id| !nodes.contains_key(id));
            rows = in_view(&self.then, &open).await?;
        }
        let mut absent = Vec::new();
        while let Some(id) = open.pop() {
            if nodes.contains_key(&id) {
                continue;
            }
            let node = self.look(id, rows.remove(&id)).await?;
            if !node.is_here && !node.is_known {
                absent.push(id);
            }
            open.extend(&node.parents);
            nodes.insert(id, node);
        }
        let in_bin = self.now.in_bin(absent, Vec::new()).await.map_err(|error| sorry(&error))?;
        for id in in_bin.tasks {
            nodes.entry(id).or_default().is_in_bin = true;
        }
        Ok(ids.iter().map(|id| (*id, place(&nodes, *id, &mut Vec::new()))).collect())
    }

    /// `then` is its row in the snapshot, if that is known already.
    async fn look(&self, id: TaskId, then: Option<Task>) -> Said<Node> {
        let is_there = |id: &FolderId| self.catalog.folders.contains_key(id);
        if let Some(task) = find(&self.now, id).await? {
            let is_here = task.parents.is_empty()
                || is_in_a_folder(&self.now, &self.catalog, &task.folders).await?;
            let parents = if is_here { Vec::new() } else { task.parents };
            return Ok(Node { is_here, is_known: true, parents, ..Node::default() });
        }
        let then = match then {
            Some(task) => Some(task),
            None => find(&self.then, id).await?,
        };
        let Some(task) = then else { return Ok(Node::default()) };
        let is_out = |id: &FolderId| is_there(id) && is_left_out(&self.catalog, *id);
        Ok(Node {
            is_left_out: task.folders.iter().any(is_out),
            parents: if task.folders.iter().any(is_there) { Vec::new() } else { task.parents },
            ..Node::default()
        })
    }

    /// Whether a task is in the snapshot, seen or not.
    pub async fn was_there(&self, id: TaskId) -> Said<bool> {
        Ok(find(&self.then, id).await?.is_some())
    }
}

/// Whether one of the folders that a row names is there. One that Wrike only names, because it is not
/// shared with the user, is.
pub(super) async fn is_in_a_folder(
    data: &Arc<dyn Backend>,
    catalog: &Catalog,
    folders: &[FolderId],
) -> Said<bool> {
    if folders.is_empty() || folders.iter().any(|id| catalog.folders.contains_key(id)) {
        return Ok(!folders.is_empty());
    }
    let in_bin = data.in_bin(Vec::new(), folders.to_vec()).await.map_err(|error| sorry(&error))?;
    Ok(folders.iter().any(|id| !in_bin.folders.contains_key(id)))
}

/// Finds many at once, but only those that are in some view.
async fn in_view(data: &Arc<dyn Backend>, ids: &[TaskId]) -> Said<HashMap<TaskId, Task>> {
    let catalog = data.catalog();
    let mut found = HashMap::new();
    let mut left = ids.to_vec();
    for root in catalog.spaces.iter().copied().chain(catalog.outside()) {
        if left.is_empty() {
            break;
        }
        let patch = data.patch(Scope::Folder(root), left).await.map_err(|error| sorry(&error))?;
        left = patch.absent;
        found.extend(patch.present.into_iter().map(|task| (task.id, task)));
    }
    Ok(found)
}

async fn find(data: &Arc<dyn Backend>, id: TaskId) -> Said<Option<Task>> {
    match data.detail(id).await {
        Ok(detail) => Ok(Some(detail.task)),
        Err(BackendError::NotFound) => Ok(None),
        Err(error) => Err(sorry(&error)),
    }
}

/// `path` has the tasks below that led here, because parents can go around in a circle.
fn place(nodes: &HashMap<TaskId, Node>, id: TaskId, path: &mut Vec<TaskId>) -> Place {
    let Some(node) = nodes.get(&id) else { return Place::Gone };
    if node.is_here {
        return Place::Here;
    }
    path.push(id);
    let mut above = Vec::new();
    for parent in &node.parents {
        if !path.contains(parent) {
            above.push(place(nodes, *parent, path));
        }
    }
    path.pop();
    let deleted = above.iter().copied().find(|place| matches!(place, Place::Deleted(_)));
    let is_all_deleted = above.iter().all(|place| matches!(place, Place::Deleted(_)));
    if node.is_known {
        // Whoever is above it and unknown is only not shared.
        return deleted.filter(|_| is_all_deleted).unwrap_or(Place::Here);
    }
    // One that is neither known nor in the bin had left before.
    match deleted.filter(|_| node.is_in_bin && !above.contains(&Place::Here)) {
        // The topmost brings back what is below it.
        Some(above) => above,
        None if node.is_in_bin => Place::Deleted(id),
        None if node.is_left_out || above.contains(&Place::LeftOut) => Place::LeftOut,
        None => Place::Gone,
    }
}

/// Everything below a task, seen or not. `None` if there are more than `most`.
pub(super) async fn below(
    data: &Arc<dyn Backend>,
    id: TaskId,
    most: usize,
) -> Said<Option<Vec<TaskId>>> {
    let mut seen = HashSet::from([id]);
    let mut open = vec![id];
    let mut found = Vec::new();
    while let Some(id) = open.pop() {
        let detail = data.detail(id).await.map_err(|error| sorry(&error))?;
        for subtask in detail.subtasks {
            if seen.insert(subtask.id) {
                found.push(subtask.id);
                open.push(subtask.id);
            }
        }
        if found.len() > most {
            return Ok(None);
        }
    }
    Ok(Some(found))
}
