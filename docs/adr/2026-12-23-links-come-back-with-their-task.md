# Links are made again when the deletion of their task is undone

**Decision.** Wrike cuts the links of a deleted task and restores the task without them. So undoing a deletion
also adds an edit for every link that this deletion has cut, with its kind and lag, and for no other link.

- **One place decides whether a link may be made without a question:** `View::comeback`. All of this has to be
  known, or else there is one question that names both tasks:
  - The link was there when the deletion left. That is read right before.
  - Wrike's own answer says that this deletion took one of the link's own two tasks away.
  - Wrike's own answer says that the user's undo brought this task back after that.
  - Nobody else was seen to delete, restore or link one of the tasks since. A deletion that Wrike has refused
    counts as that.
  - Whenever both tasks were there since, it was for at most ten minutes. A link does not tell when it was made
    or removed, so in a longer time somebody can have done both unseen. If the clock of the computer is set,
    the times of Wrike's answers move along with it. A look that seems to be from before the restore counts as
    unknown, because then somebody has set the clock while the application was closed.
  - The dates fit the link at the moment of sending. Otherwise Wrike would move the second task, and the
    question says so. An answer to a question that did not say so does not cover it: then there is a second one.
    The second task never fits if it is too early on the plain calendar, whether or not there is working time in
    between: somebody can work on days that are off for the others.
- **A deletion that never reached Wrike has cut nothing**, so nothing is made. That is only believed if the
  request did not get out, or if the task was read afterward and is unchanged.
- **Each deletion has a list of the links that it cuts**, with those of subtasks that go along. Undoing it
  wants just those back, also if a colleague was faster with restoring the task. A redo deletes the task anew,
  but a link that had not come back in between is still on the list of the earlier deletion. So an undo looks
  through the whole chain of undos and redos below it, and wants back what every deletion in it that no longer
  counts has cut.
- **Links of subtasks are always a question.** Wrike does not say which subtasks went with a deleted task, or
  came back with it. If the user deletes subtasks together with their parent task, they leave before it, so
  that Wrike confirms each of them.
- **A link whose other task is still away waits for that one**, whoever brings it back. Undoing the deletion
  of that one and redoing it does not end this. If a link has taken its place by then, it is not made. If two
  links between the same tasks wait, the one that was certainly there comes back.
- **The deletion waits until the links are known.** If the task names a link that nobody has read yet, or no
  longer names one that was there, that is read first. The same goes for its subtasks.
- **A link that comes back is an ordinary new link** with the local id of the old one. It is on the screen as
  soon as both tasks are, survives a restart, goes with a redo, keeps what the user changes about it, and is
  refused by Wrike like any other.
- **It leaves last, and only after a look.** Both tasks and the links between them are read after the restore,
  and half a minute after the last edit of the user that can move tasks. If the two tasks are linked by then,
  in either direction, that link counts and none is made.

**Also decided: answers of the user have an order.** Two answers without an edit between them had the same
rank, and the engine had to guess which was the last. Now they are counted.

**Also decided: what the user has not seen is not replaced after a failure either.** If an edit is given back
to the user, the next edit of the same thing used to go on from what Wrike has. That is only right if nobody
else has changed it. Otherwise the next edit now gives a question, as after a conflict. This is about every edit
and not only about links.

**Why.** The task without its links looks complete, so nobody would notice that the plan has lost its order.
Making the links blindly is worse: they move tasks that a colleague has placed meanwhile. Earlier versions of
this made every link except in the cases known to be wrong, and each review found another such case. Now a case
that nobody has thought of gives a question.

**Not chosen.** A mark on the link that says that a deletion has cut it: it says nothing about which one, so
an undo brought back links that a colleague had removed long before. Asking Wrike for the links of the deleted
task: it no longer names them. Sending the links together with the restore: a second link between the same
tasks is an error, and nobody would have looked at the dates. Accepting whatever Wrike moves and reporting it
afterward: the user would have to repair it.

**What stays, and for how long.** The lists go with the history, after 30 days. A link that still waits for a
task stays with its two actions until the task is back or erased.

**Limits.**

- Some questions are not needed: if the answer to the deletion or the restore was lost, if the application was
  offline or closed for more than ten minutes between the restore and the look, or if Wrike showed the task
  once more after its deletion.
- If a colleague links the tasks and removes that link again within ten minutes after the restore, and nothing
  was read in between, the old link is made. The same goes for a link that Wrike itself brings back without
  saying so. In the one live test Wrike brought none back.
- After a restart only the clock on the wall is left. If somebody sets it back while the application is closed,
  by as long as that has been, give or take ten minutes, a longer time looks like a moment, and the link is made
  without a question.
- If a colleague restores the other task while the user's own is still away, and that is never seen here, there
  is no question. Wrike has no links to a deleted task, so nobody can have removed this one in between.
- The work schedules of single people are not read. If one of them has other days off than the account, a link
  with a lag can still move a task without a question.
- If the user can no longer see the task at the other end, the link waits, and nobody is told. Once the user
  can see that task again, there is a question.
- Wrike does not make a link whose kind does not fit the tasks, such as the end of one task before a milestone.
  If such a link existed, the user gets it back as a question.
- A change of kind or lag by a colleague that was never read before the deletion is not known. A link that a
  colleague made seconds before the deletion, or that Wrike never could show, does not come back.
- Subtasks are not read before their parent task is deleted. If a colleague has linked one, that is only known
  after the next change of the subtask or the hourly scan. Until then nobody is told that such a link is gone,
  and the same goes for subtasks that were never loaded.
- **Deletions from before the update.** One that still waits behaves like a new one. One that is on its way
  gives questions about the links of the task itself. For one that has arrived, or was already undone, nothing
  is known: those links do not come back and nobody is told, as before the update.

**Enforced by** `crates/store/tests/it/links.rs`, `crates/sync/tests/links/`, and the simulation of linked
tasks. There a colleague deletes, restores, links and unlinks the same tasks. For every link that was made, it
checks which edit it was made for and what had cut it, and for every link that was cut, that it is back or the
user was asked.
