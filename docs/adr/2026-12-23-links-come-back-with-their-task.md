# Links are made again when the deletion of their task is undone

**Decision.** Wrike cuts the links of a deleted task and restores the task without them. So undoing a deletion
also adds an edit for every link that this deletion has cut, with its kind and lag, and for no other link.
Whether Wrike brings links back by itself does not matter.

- **Each deletion has a list of the links that it cuts**, written down when it leaves. A link that is in doubt
  at that moment is on it, one that the user or a colleague removed before is not. Undoing the deletion brings
  back what is on its list. The next deletion of the same task starts a new list, and the old one is void.
- **Subtasks count if Wrike deletes them too.** Those are the ones that are in no folder and below no task
  that stays. The links of a subtask that stays are not on the list.
- **A link whose other task is still away waits for that one.** It is off the list as soon as it is in Wrike,
  or another link is between the two.
- **In doubt, the user is asked.** The link is on the screen, but it is not sent before the user has agreed.
  It is in doubt who has removed it if somebody else deleted the task first, if a subtask that should have
  gone was still there afterward, or if the task came back without an undo of its deletion: a colleague
  restored it, it came with a folder, or an answer was out of date.
- **The deletion waits until the links are known.** If the task names a link that nobody has read yet, or no
  longer names one that was there, that is read first. The same goes for its subtasks.
- **A link that comes back is an ordinary new link** with the local id of the old one. It is on the screen as
  soon as both tasks are, survives a restart, goes with a redo, and is refused by Wrike like any other.
- **It leaves last, and only after a look.** Both tasks and the links between them are read after the restore,
  and half a minute after the last edit of the user that can move tasks. If the two tasks are linked by then,
  in either direction, that link counts and none is made.
- **It moves nothing without a question.** If the dates no longer fit the link, Wrike would move the second
  task. Then the link is not sent, and the user decides with the question that a refused edit gets.
- **Without its other task it is dropped quietly**, unless the user has changed it since. That happens once
  Wrike has said twice, half a minute apart, that the task is not there. If that task comes back later through
  an undo, so does the link. A link that the user has changed becomes a question instead.

**Also decided: answers of the user have an order.** Two answers without an edit between them had the same
rank, and the engine had to guess which was the last. Now they are counted.

**Why.** The task without its links looks complete, so nobody would notice that the plan has lost its order.
Making the links blindly is no better: Wrike then moves tasks that a colleague has placed meanwhile.

**Not chosen.** A mark on the link that says that a deletion has cut it: it says nothing about which one, so
an undo brought back links that a colleague had removed long before. Asking Wrike for the links of the deleted
task: it no longer names them. Sending the links together with the restore: a second link between the same
tasks is an error, and nobody would have looked at the dates. Accepting whatever Wrike moves and reporting it
afterward: the user would have to repair it.

**Limits.** If Wrike shows a task once more after its deletion, the user gets a question that was not needed.
If Wrike brings a link back with its task and a colleague removes it within seconds, before anything was read,
it is made again. Wrike does not make a link whose kind does not fit the tasks, such as the end of one task
before a milestone. If such a link existed, the user gets it back as a question. A change of kind or lag by a
colleague that was never read before the deletion is not known. A link that Wrike could not show for a long
time counts as there. A link that a colleague made seconds before the deletion, that belongs to a subtask that
was never loaded, or that Wrike never could show, is not known and does not come back.

**Enforced by** `crates/store/tests/it/links.rs`, `crates/sync/tests/links.rs`, and the simulation of linked
tasks, which deletes and restores them and checks every link and every date.
