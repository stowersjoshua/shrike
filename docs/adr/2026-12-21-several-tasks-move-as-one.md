# Several selected tasks move as one

**Decision.** Dragging a selected bar, or a move by key, moves every selected task by the same number of
usual working days, in one batch and one step to undo. The batch holds only tasks that the user chose.

- A drag of an unselected bar moves that bar alone. The group is fixed when the drag begins.
- A selected summary task moves its own dates, never those of its subtasks. Milestones move like the rest.
- Tasks without dates stay without dates. The label counts them, as well as the tasks that are out of view.
- A selected task that depends on another selected one gets the dates the user gave it. Predecessors are
  sent first, so that Wrike has nothing left to shift. Dependents that are not selected are estimates.
- With Shift, the chains of all selected tasks move, and a task that is in two chains moves once.
- If Wrike refuses one task, only that one goes back and asks for attention. Undo takes back the others too.
- If one task reaches the first or last date that Wrike accepts, all of them stop there, with the reason.
- A task that is worked on at weekends moves by the usual working days as well. If that would contradict a
  link or change which of two linked tasks starts first, the later one moves on until it does not. The
  preview says so, and highlights each link whose free time changes; one is named, several are counted.

**Why.** Moving by calendar days would put starts on weekends. A task that counted its own weekends would
fall behind the others. Stopping one task but not the rest would squeeze the plan without a word.

**Consequences.** After a stop or a correction, distances may differ from before. Links that are already
contradicted stay so. A correction only ever moves tasks later.

**Enforced by** `crates/timeline/tests/it/several.rs`, with random chains, and `crates/ui-gantt/src/tests/several.rs`.
