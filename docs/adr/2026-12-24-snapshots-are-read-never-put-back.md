# Snapshots are read, never put back as a whole

**Decision.** A snapshot is a copy of the account's database, in a folder of its own next to it. An agent reads
it through the same tools as the current data and repairs what is broken with ordinary edits.

- **The database is never replaced by a copy.** Wrike has moved on since, and so have the edits that were sent.
  An old database would send some of them twice and take the work of colleagues for its own old state.
- **SQLite makes the copy** (`VACUUM INTO`), from a connection that only reads. Nobody waits for it, and what
  is in it belongs together. Edits that were not sent yet are part of it.
- **What nobody needs for a repair is left out:** drafts, saved views, and the agents with their keys. The token
  is in the keyring and was never there.
- **The ids stay the same,** because the database never gives one out twice. A snapshot of another database, as
  after signing in again, says nothing about the current one and is not offered.
- **What is not known is no difference.** Comments and files of a task are loaded when it is opened, and tasks of
  a space that is no longer synced are gone from here but not from Wrike. Comparing says so instead of guessing.
- **One is taken before an agent changes something,** if the last one is older than a day, and only if the first
  sync is over. Ten of these are kept. Those that the user took stay until the user deletes them.
- **A snapshot shows an agent no more than the current data does.** The same rules apply.

**Why.** Undo takes back one change after the other, for 30 days, and stops where a colleague has changed
something since. After hundreds of changes that build on each other somebody has to look at what was there
before and decide task by task. An agent can do that well, if it can see both states.

**Not chosen.** Restoring from the preferences with one click: it would need the same decisions, without anybody
to make them. An export as text: it would need a reader of its own, and the database has one.

**Enforced by** the tests of the capability `snapshots`.
