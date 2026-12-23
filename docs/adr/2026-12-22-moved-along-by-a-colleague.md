# What comes after a colleague's change is not the user's doing

**Decision.** If somebody else has certainly changed a task of a chain, no new dates of the tasks after it
count as Wrike's answer to the user's own move, whatever their time is. The user is asked instead. This makes
"What Wrike moves along" of `2026-12-22-ask-when-in-doubt.md` more precise; the rest of that decision stands.

- A task was certainly changed by somebody else if it is not where the user has just moved it, or if its
  working time is another one. In the look right after a move, also if Wrike dates its change more than 2
  seconds away from the move.
- This holds when the engine looks right after a move, and for as long as tasks of the chain are watched. So
  the engine keeps where each of them came to rest, also those that the user gave no dates.

**Why.** Wrike moves everything after a task that somebody changes. If that happens in the second of the
user's move, the later tasks have the time and the length that the user's move would have given them, and only
the task before them shows who it was.

**Consequences.** Without such a trace, dates that a colleague gives within 2 seconds of the user's move can
still be taken for Wrike's own doing: if they move a task in the middle and keep its length, or move the first
task again before anything shows it. Comparing the size of the shift is still no option.

**Enforced by** `crates/sync/tests/doubt.rs` and the simulation of linked tasks.
