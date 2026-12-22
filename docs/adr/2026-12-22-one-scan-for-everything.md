# One scan of the root folder compares everything

**Decision.** The hourly comparison of all ids lists the account's root folder instead of each space.
It is compared with every task that we have, whatever folder it is in. This replaces the scans per synced
space of `2026-12-21-sync-model.md`; the rest of that decision stands.

- If the user left a space out, the root folder would name tasks that are not wanted. Then each synced
  space is compared, and each folder at the top that is no space. Tasks in no folder at all are read by id.
- The same happens for six hours if Wrike refuses to list the root folder or fails three times in a row.
- A task counts as left out only if it is in no synced space and in no folder outside of all spaces.

**Why.** In a real account, 31 % of the tasks were in no space, so erased tasks, changed links and moved
folders there were noticed late or never. One list of everything takes 5.7 seconds for 7,400 tasks and
needs fewer requests than one for each space (`docs/research/wrike-api.md`, section 23).

**Enforced by** `crates/sync/tests/outside.rs`, and by the simulation, whose worlds have such tasks.
