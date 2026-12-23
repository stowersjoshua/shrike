# One time for all changes does not tell who moved a task

**Decision.** This makes two rules of `2026-12-22-ask-when-in-doubt.md` more precise; the rest of that decision
stands.

- **A change long after the last move** still needs no question if only the dates of the task are different. If
  something else about it is different as well, the user is asked. The engine keeps a number for everything
  except the dates with each task that it watches, and compares that.
- **A link that a list does not name** is asked for by its id before anybody forgets it, whoever made it. Until
  the answer is there, moving the first task counts as moving the second one.

**Why.** Wrike has one `updatedDate` for all changes of a task. If it moves a linked task a few seconds late, the
network has gone by then, and a colleague renames the task, the time is the one of the new title. The dates
passed for the colleague's, and the user never learned that their own were gone. Lists can lag behind after any
change, also after a colleague's, and a task that moved along unnoticed was not put back.

**Consequences.** If a colleague changes only something that we do not read, the dates still pass for theirs. If
they move a task and rename it, there is one question more. A link that is really gone costs one more request.

**Enforced by** `crates/sync/tests/quick_moves.rs`, `crates/sync/tests/doubt.rs` and the simulation of linked
tasks.
