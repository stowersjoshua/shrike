# The user is asked when somebody else may have changed something

**Decision.** An edit goes to Wrike without a question only if what it replaces is known to be what the
user saw. These rules came out of the second review of the engine:

- **A look counts only from after the edit.** What was read before can be older than what a colleague
  did. Whatever changes, moves or deletes a task, a link or a comment leaves within 5 seconds of the
  answer to that look, or there is another look. The same goes for the tasks that Wrike moves along. An
  answer that took longer than that is old when it comes and does not count, unless three in a row were
  slow: then the connection is slow, and edits must leave nevertheless. If every answer takes more than
  half a minute, moves of linked tasks wait until that is over.
- **After a lost answer**, an edit is sent again only if the task's `updatedDate` is the one from before.
  Otherwise the edit may have arrived and somebody may have reversed it. A link does not tell when it was
  changed, so after ten minutes without a look the user decides.
- **A deletion** remembers the whole task as the user saw it, and asks if anything in it changed. Comments,
  files and subtasks do not count.
- **Later edits of the same thing** do not get past a question about an earlier one. They still expect what
  the user saw, so they wait as well if Wrike has something else.
- **What Wrike moves along** is read right before a move leaves and right after it. Only a change in
  between counts as Wrike's own, and only if Wrike dates it within 2 seconds of the move and the working
  time of the task is the same as before. Links that Wrike names and we do not know yet are read first.
- **A task stays where the user put it.** If a move can push away a task that the user gave dates to in the
  same action or later, that task is watched until a read from 30 seconds afterward shows it in its place.
  If Wrike moved it, the user's dates are sent again. If somebody else may have done it, the user is asked.
  An answer to a question counts as given at the time of the answer, and dates that an undo brings back as
  given by the undo.
  This also covers a task that could not be read before the move, and a link of our own that a list does
  not show: Wrike may only be slow, so the link is asked for by its id before anybody forgets it.
- **An answer covers only what the question showed.** If the user brings back a deleted task that had
  changed before, there is a second question about the change. If the user keeps what a colleague wrote,
  a later edit that still waits must not replace it either without a question of its own.
- **A new value answers an old question.** If the user gives a title, status, date or other short value once
  more and it arrives, the question about the last one ends. Descriptions, comments and text fields keep
  their question, because the text in it may be nowhere else. So do dates if the user moved several tasks
  at once: whoever moves a chain has not answered a question about one of its tasks.
- **One move after the other.** An edit that can move a task waits until it is known what the last move did
  to that task. Otherwise nobody can tell what came of which.
- **A chain settles from the front.** Wrike moves linked tasks in the same second. If one has not moved, it
  is looked at again after 3 seconds before the next edit leaves. Only the first task that is out of place
  is sent again, and a second time only after 5 quiet seconds.
- **A change long after the last move**, more than 30 seconds, has nothing to do with that move and needs no
  question.
- **Moves of one action** are sent in the order of the links, whatever order the view gave them.
- **Both halves of a move** to another folder are one decision.
- **What cannot be looked for** is reported after half an hour. A new task or a file is never sent again
  without the user.
- **Dates that Wrike ignores** count as refused if there was nothing in them that it had to correct.

**Why.** An edit that is lost, sent twice or sent over the work of a colleague costs more than a question.
Between the last look and the write there is always a moment that Wrike's API gives us no way to close.
For the same reason, dates that a colleague gives a linked task within two seconds of the user's move can be
taken for Wrike's own doing. Comparing the size of the shift would catch that, but it would also ask without
need wherever Wrike counts working days differently from us.

**Enforced by** `crates/sync/tests/doubt.rs`, `crates/store/tests/it/outbox.rs`, and the simulation, which
compares titles, descriptions and dates with a record of what everybody did.
