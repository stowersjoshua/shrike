//! Checks of [`Backend::folder_counts`].

use std::sync::Arc;

use super::{Probe, ok, wait};
use crate::{Backend, Edit, FolderId, NewTask, Scope};

/// The numbers next to the folders are those of the open tasks that the folders show.
pub fn folders_count_their_open_tasks(backend: Arc<dyn Backend>) {
    let probe = Probe::new(backend);
    let count = |folder: FolderId| {
        let counts = ok(wait(probe.backend.folder_counts()), "folder_counts");
        assert!(counts.values().all(|n| *n > 0), "a folder without open tasks is left out");
        counts.get(&folder).copied().unwrap_or(0)
    };
    let (folder, other) = (probe.folder, probe.other);
    let above: Vec<FolderId> = probe.above(folder);
    let start = count(folder);
    let start_above: Vec<u32> = above.iter().map(|id| count(*id)).collect();

    let first = probe.create(probe.new_task("First"));
    let sub = probe.create(NewTask { folder: None, parent: Some(first), ..probe.new_task("Sub") });
    assert_eq!(count(folder), start + 2, "a subtask counts where its parent is");
    let now: Vec<u32> = above.iter().map(|id| count(*id)).collect();
    let more: Vec<u32> = start_above.iter().map(|n| n + 2).collect();
    assert_eq!(now, more, "a folder counts what is in its subfolders");

    // Now the subtask is there twice, and folders above both would find both tasks twice.
    probe.submit(vec![Edit::AddFolder(sub, folder), Edit::AddFolder(first, other)]);
    assert_eq!(count(folder), start + 2, "a task in two places counts once");
    probe.agrees_on_counts();

    probe.submit(vec![Edit::SetStatus(first, probe.done)]);
    assert_eq!(count(folder), start + 1, "a completed task does not count, its open subtask does");
    probe.agrees_on_counts();
    probe.submit(vec![Edit::SetStatus(first, probe.active)]);
    let receipt = probe.submit(vec![Edit::DeleteTask(sub)]);
    assert_eq!(count(folder), start + 1, "a deleted task counts");
    ok(wait(probe.backend.undo(receipt.undo)), "undo");
    assert_eq!(count(folder), start + 2);
    probe.agrees_on_counts();
}

impl Probe {
    /// Every folder has as many open tasks as its number says.
    fn agrees_on_counts(&self) {
        let catalog = self.backend.catalog();
        let counts = ok(wait(self.backend.folder_counts()), "folder_counts");
        for (id, folder) in &catalog.folders {
            let set = self.tasks(Scope::Folder(*id));
            let open = set.tasks.iter().filter(|t| catalog.status_group(t.status).is_open());
            let counted = counts.get(id).copied().unwrap_or(0);
            assert_eq!(counted as usize, open.count(), "the number of “{}”", folder.title);
        }
    }
}
