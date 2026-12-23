# Links are made again when the deletion of their task is undone

**Decision.** Wrike cuts the links of a deleted task and restores the task without them. So undoing a
deletion also adds an edit for every link that went with it, with its kind and lag. Whether Wrike brings
links back by itself does not matter.

- **What went with the task is written down when the deletion leaves.** From then on each link knows which
  deletion cut it, also a link of a subtask and one that is in doubt at that moment. A link that the user or a
  colleague removed before has no such mark. A deletion that never left cuts nothing, so undoing it sends
  nothing about links.
- **The deletion waits until the links are known.** If the task names a link that nobody has read yet, or no
  longer names one that was there, that is read first. The same goes for its subtasks.
- **A link that comes back is an ordinary new link** with the local id of the old one. It is on the screen as
  soon as both tasks are, survives a restart, goes with a redo, and is refused by Wrike like any other.
- **It leaves last, and only after a look.** Both tasks and the links between them are read after the restore,
  and half a minute after the last edit of the user that can move tasks. If the two tasks are linked by
  then, in either direction, that link counts and none is made.
- **It moves nothing without a question.** If the dates no longer fit the link, Wrike would move the second
  task. Then the link is not sent, and the user decides with the question that a refused edit gets.
- **Without its other task it is dropped quietly.** That happens once Wrike has said twice, half a minute
  apart, that the task is not there. If that task comes back later through an undo, so does the link.

**Also decided: answers of the user have an order.** Two answers without an edit between them had the same
rank, and the engine had to guess which was the last. Now they are counted.

**Why.** The task without its links looks complete, so nobody would notice that the plan has lost its order.
Making the links blindly is no better: Wrike then moves tasks that a colleague has placed meanwhile.

**Not chosen.** Asking Wrike for the links of the deleted task: it no longer names them. Sending the links
together with the restore: a second link between the same tasks is an error, and nobody would have looked at
the dates. Accepting whatever Wrike moves and reporting it afterward: the user would have to repair it.

**Limits.** Wrike does not make a link whose kind does not fit the tasks, such as the end of one task before a
milestone. If such a link existed, the user gets it back as a question. A change of kind or lag by a colleague
that was never read before the deletion is not known. A link that Wrike could not show for a long time counts
as there. A link that a colleague made seconds before the deletion, or that belongs to a subtask that was
never loaded, is not known and does not come back.

**Enforced by** `crates/store/tests/it/links.rs`, `crates/sync/tests/links.rs`, and the simulation of linked
tasks, which deletes and restores them and checks every link and every date.
