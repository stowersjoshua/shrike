# Files stay on this computer while they are used

**Decision.** Opening a task is the only sign that its files matter. Nothing is fetched for tasks that
nobody opens. What is fetched goes again by itself.

| What | Fetched | Deleted |
|---|---|---|
| Files up to 2 MB | When their task is opened, at most 20 MB for one task, smallest first. Not on a metered connection | Never opened: 7 days after the task was last open. Opened: 30 days after the last time |
| Files over 2 MB | When they are opened | 30 days after they were last opened |
| Files over 25 MB | When they are opened | 7 days after they were last opened |
| Small pictures for lists | When their row shows | Like files up to 2 MB |

- **One limit for everything,** 500 MB unless the user chooses another one. When it is reached, files that
  were only fetched ahead go first, then those that were not opened for longest.
- **A file that was handed out a moment ago stays,** even if it is larger than the limit, because a program
  is about to open it.
- **All of it is in the cache directory.** It is never the only copy, backups leave it out, and the user can
  delete it at any time. Files that Wrike does not have yet are kept with the database and are not part of
  this.
- **There is no "keep forever".** "Save as…" does that, in a place that the user knows.
- **Fetching ahead gives way.** It waits for what the user asked for and for the sync, one file at a time,
  and stops when another task is opened. A failure is silent; opening the file tries again.
- **Pictures and text are shown inside the window.** Everything else goes to the program that the desktop
  has for it. Office files, PDF and video have good ones already.

**Why.** The files that one user can see were counted, without looking into them: 876 files of four years
take 440 MB. A typical one has 55 KB, only 37 have more than 1 MB, and three videos take more than half of
the space. So small files cost next to nothing and are worth having at once, while a few large ones decide
how much space is taken. Two of three files are pictures and one of five is text, and starting another
program for each of them is what makes looking through them slow.

**Not chosen.** Fetching the files of all tasks: most are never opened. Only a limit, as before: a video that
was watched once would stay until something else needs its space, perhaps forever.

**Enforced by** `crates/runtime/src/tests/files.rs` and `crates/ui-detail/tests/`.
