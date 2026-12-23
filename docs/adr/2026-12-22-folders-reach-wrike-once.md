# A folder is made once, and deleted only when it is empty

**Decision.** Edits of folders go through the same outbox as edits of tasks. What is different:

- **One write at a time.** Wrike wants changes of folders one after the other, so only one is on its way.
  Moves of tasks into folders are changes of tasks and do not wait for each other.
- **A new folder carries our mark** in `metadata`. After a lost answer it is looked for in the list of all
  folders, without the filter for `metadata`, because nobody has measured that one. If the list leaves the
  marks out, every folder that could be ours is read by its id: the same title and parent, or made since.
  If that does not tell either, the user decides. It is never sent again on a guess.
- **Everything waits for its folder.** What goes into a new folder leaves once the folder exists. A task is
  taken out of its old folder with the same request that puts it into the new one, or after it. While the
  user has to decide about the new place, the task stays in the old one, in Wrike and on the screen.
- **A deletion looks first.** Wrike deletes everything in a folder with it. So two questions leave at once:
  what the folder says about its own folders, and which tasks are in it or below it. Both answers must have come
  at most 5 seconds before the deletion leaves. On a slow connection, what they say is older than that by
  the time that they took. What they say is compared with what the store has, and
  whatever does not fit is read by its id. A folder that Wrike names but does not show counts as one. If in
  doubt, the folder is not empty, and the user gets the edit back. The deletion waits for every edit that
  takes something out of the folder, also one that the user made after deleting it.
- **A deletion is for the folder that the user saw.** If a colleague has renamed it since, the user is
  asked. If Wrike keeps refusing to say which tasks are in it, the user gets the edit back as well.
- **One "not found" is not enough.** A folder counts as gone when Wrike says so again a minute later.
- **"Not found" can mean "not yet".** For two minutes after a folder was changed, an answer that lacks it
  does not count, whatever the clock of the computer shows.
- **Rows carry the number of their request.** A list that left before our own write takes nothing back.
- **A folder that is gone** while something is to go into it is a question. "Use mine" restores the folder
  first. One that was erased cannot come back, and the user is told.
- **Giving up a refused folder** gives up the moves of the same action, and what these moves had replaced
  counts again. If anything else is in the folder, the user has to move or delete that first.
- **Undo never hides anything.** It is refused if a folder with something in it would go, or if a task or a
  folder would come back where nobody finds it, also because the user is about to delete that folder.
- **Nothing counts as seen that nobody showed.** If a colleague renames a new folder or task before the
  application knows that it arrived, a rename by the user becomes a question. So does an old edit that the
  user sends once more while its task or folder is in the recycle bin.

**Why.** A folder that is made twice is a nuisance, but one that is deleted with the work of a colleague is
a loss that this user may not even see. Between the last look and the deletion there is still a moment that
Wrike's API gives us no way to close. Asking Wrike to filter by `metadata` would be cheaper than reading the
list of all folders, but it only matters after a lost answer.

**Enforced by** `crates/sync/tests/folders.rs`, `crates/store/tests/it/folders.rs`,
`crates/store/tests/it/folder_properties.rs`, and the simulation, in which the user and a colleague make,
rename, move, delete and restore folders.
