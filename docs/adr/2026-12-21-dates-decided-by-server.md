# Wrike decides final dates

**Decision.** While dragging, the Gantt shows an estimate from our own working-day calculation. We send only
the user's edit, then fetch the task and everything downstream of it and show what the server says.

**Why.** Wrike shifts dependents, honours personal schedules and adds start constraints that its API does
not reveal. A local scheduler would disagree with it in ways nobody could explain.

**Consequences.** Wrike has already moved the dependents when it answers, but the answer holds only the
edited task, so the engine reads the others next. Dependents may move a moment after the drop. The UI marks them as "may move".

**Enforced by** unenforced.
