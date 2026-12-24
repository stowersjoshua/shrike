# Time and direction together tell who moved a task

**Decision.** This makes `2026-12-22-ask-when-in-doubt.md` more precise; the rest of that decision stands.

- A linked task that changed in the second of a move by the user counts as moved along only if it went the same
  way as the moves that can have taken it. If it went the other way, somebody else did it, and the user is asked.
- If the user moves the first task again while an earlier move can still have an effect, the second task follows
  the new move only if it changed after that move arrived and went as far as that move alone takes it.

**Why.** Wrike gives a change only a time in whole seconds. A colleague who changed a task in the same second
passed for Wrike, and dates that the user had chosen before replaced theirs without a question. And when Wrike
was slow, an effect of the first move passed for one of the second, and the dates of the user were gone.

**Consequences.** A colleague who moves a task the same way in the same second is still not noticed. Distance
cannot tell in general: in a long chain, weekends add up, and a task goes farther than the first one. Moves by a
new link are not judged, because nobody knows how far a link takes a task.

**Enforced by** `crates/sync/tests/quick_moves.rs` and the simulation of linked tasks.
