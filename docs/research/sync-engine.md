# Sync engine design

Status: proposal, 2026-12-21. **[obs]** = seen in the prototype, **[doc]** = Wrike API docs, **[test]** = unverified (see section 9). Other numbers are starting values to tune.

## Summary

- SQLite holds the last known server state (*base*) and an *outbox* of user intents. Views read *effective* rows: base with live intents replayed on top.
- Pull is an ascending `updatedDate` walk per synced root, backed by a periodic ID scan. Deltas give speed, the scan correctness.
- Writes are recorded before sending. Unknown outcomes are verified by reading, never blindly repeated.
- The engine is a deterministic step function, tested by a seeded simulator.

Other sync engines get ordering from their own servers: [Linear](https://github.com/wzhudev/reverse-linear-sync-engine) (reverse-engineered) follows a global `lastSyncId`, [Replicache](https://doc.replicache.dev/byob/remote-mutations) stores a `lastMutationID` with each effect. Wrike offers neither, so we borrow their client model, not their guarantees. Mail clients are closer: [RFC 4549](https://www.rfc-editor.org/rfc/rfc4549.txt) and [Mailspring](https://github.com/Foundry376/Mailspring-Sync) (queued local-then-remote tasks, shallow and deep scans). Android calls this [lazy writes](https://developer.android.com/topic/architecture/data-layer/offline-first).

## 1. Pull

**Cursor.** One per (root, feed), equal to the highest `updatedDate` received. Server timestamps only, so local clock skew cannot matter. Each pass starts at `cursor − 120 s`; unchanged rows are skipped. Overlap catches late-visible records, but [not very late ones](https://www.vincentschmalbach.com/preventing-missed-updates-in-time-based-api-syncs/), hence the scan.

**Pagination.** `nextPageToken` "applies an offset" **[doc]**, so an item leaving the results mid-walk makes a later one skip. Use keyset paging instead:

1. Request `sortField=UpdatedDate&sortOrder=Asc&pageSize=1000`, with `updatedDate.start` and no end.
2. In one transaction, upsert the page and set the cursor to its last `updatedDate`.
3. Repeat from the new cursor until a page is short. Items edited meanwhile move to the end and are seen again.
4. If a full page shares one second, use the token within that second only.

A full sync is the same walk from the epoch, so it resumes after a crash. Bounds and sort order: **[test]**.

**Accepting a snapshot.** Number every request at dispatch. Apply a task if `(updatedDate, dispatch_no)` is newer than the stored pair. If the request was dispatched before our latest acknowledged write to that task, discard it and set a stored `refetch` flag, so a crash cannot lose the change.

**Things a delta cannot show**

| Case | Detection |
|---|---|
| Moved out, access lost | Missing from ID scan → probe by ID |
| Folder moved in, tasks not bumped **[test]** | New folder in tree → fetch its subtree |
| Deleted | Recycle Bin feed with its own cursor **[obs]** → tombstone |
| Erased | ID scan, then probe returns 404 |
| Dependency added or removed | ID scan with `fields=["dependencyIds"]` → compare sets |
| Dependency type or lag changed | Refetch `/dependencies/{ids}`: open Gantt every 60 s, others with the scan |
| Comments, attachments | `createdDate` windows of 7 and 30 days; edits and deletions only on refetching a task |

**ID scan.** List the root folder with minimal fields, one request per 1,000 tasks. Fetch unknown or newer IDs. *Missing* IDs are only suspects, because offset paging can skip. Probe them, bisecting when one erased ID fails the batch **[obs]**:

- `WsTask` elsewhere: remove the membership; drop the task when no root holds it.
- `RbTask`: tombstone.
- 403 or 404: purge only after a second scan at least 10 minutes later.
- Root returns 403/404, or over 20 % of it is missing: freeze it, keep the data and show a banner.

**Polling tiers**

| Tier | Data | Interval |
|---|---|---|
| Visible | Open scope and open task's comments | 15 s; at once on focus |
| Subscribed | Pinned roots, folder deltas, Recycle Bin, comments | 60 s, growing ×1.5 to 5 min while quiet |
| Reference | Workflows, contacts, custom fields | 6 h, or on an unknown ID |
| Scan | IDs and dependencies per root | Daily, and at start if older than 6 h |
| Other | Unpinned folders | On opening; evict after 14 days |

Multiply intervals by 5 when unfocused and by 15 on battery or a metered network. Ten pinned roots cost roughly 40 requests/min.

**Suspend and network.** On logind [`PrepareForSleep`](https://www.freedesktop.org/software/systemd/man/latest/org.freedesktop.login1.html), stop dispatching. On resume, mark in-flight writes uncertain, wait for [`GNetworkMonitor`](https://docs.gtk.org/gio/iface.NetworkMonitor.html), then run: visible pull, outbox, other tiers. After 28 days offline, load comments per task instead.

**Budget.** The 400/min limit applies to "IP or access token" **[doc]**, so other tools may share it. Token bucket: 5/s, burst 20, at most 4 concurrent requests.

| Lane | Work | May spend |
|---|---|---|
| P0 | User writes and their checks | Everything |
| P1 | Visible data, post-write refetch | Down to 5 tokens |
| P2 | Subscribed roots | Down to 10; max 120/min |
| P3 | Scan, backfill, reference | Down to 15; max 60/min |

A job waiting 10 minutes rises one lane. A 429 pauses all lanes with [full-jitter backoff](https://aws.amazon.com/blogs/architecture/exponential-backoff-and-jitter/) and halves the rate, which then recovers by 10 % per minute.

## 2. Push

**Intents, not rows.** Examples: `SetTitle`, `SetSchedule`, `SetCustomField(id)`, `AddAssignee`, `RemoveParent`, `CreateTask`, `AddDependency`, `AddComment`, `MoveBefore`. Each stores the new value and the *expected* one: what the user saw when editing.

`SetSchedule` is one atomic value (type, start, due, duration, weekends). A duration sent alone clears the dates, and a due date alone makes a milestone **[doc]**, so always send the full group.

**Overlay.** Replicache [rewinds, patches, then replays pending mutations](https://doc.replicache.dev/concepts/how-it-works). We do this per entity: any change to base or outbox recomputes the effective row in the same transaction. As in [Figma](https://madebyevan.com/figma/how-figmas-multiplayer-technology-works/), incoming server values never cover an unacknowledged change, so nothing flickers.

**Coalescing.** Unsent intents only. Same field: last value, first expected value. Add and remove of one member cancel out. Edits fold into an unsent create; create plus delete vanish. Commit drags on release and text on blur, then wait 500 ms. Fields of one task share a PUT; on 400, split it to find the bad one.

**Ordering.** FIFO per entity, parallel across entities. An intent touching two tasks (dependency, rank) waits for both. Entities have a permanent local integer `lid`; `remote_id` is null until created. IDs are resolved at dispatch, so an edit waits for its create.

**Unknown outcomes.** Wrike documents no [idempotency keys](https://docs.stripe.com/api/idempotent_requests). Commit `sending` before any network I/O; at startup every `sending` becomes `uncertain`.

| Intent | How to verify |
|---|---|
| Set, add/remove, delete | Read the task; if the result is there, done; otherwise requeue |
| Create task | Send `metadata` `{key:"mid", value:<uuid>}`, then filter the parent folder by it. Both are documented, and metadata is private per app **[test]** |
| Add dependency | List the task's dependencies, match the pair. Re-creating an existing one is an error **[doc]** |
| Comment | Match own author, text and time. If absent, ask "Send again?", as duplicates notify people |

For creates, look at once and after 30 s before resending. A request applied even later can still duplicate; the scan reports two tasks with one `mid`.

**Retry classes**

| Result | Action |
|---|---|
| Never sent (DNS, refused) | Requeue with backoff, 1 s to 5 min |
| Timeout, reset, 5xx | `uncertain` → verify |
| 429 | Requeue; global pause; not counted as an attempt |
| 401 | Stop engine, refresh token once, then ask to sign in; outbox kept |
| 400, 403 | `failed` |
| 404 | Probe the task, then `failed` or "deleted remotely" |

**Permanent failure.** The view returns to the server value and the task gets a badge. A "Needs attention" list keeps the attempted value with Retry, Edit and Discard. Failed creates stay visible as drafts. Later intents continue unless they need the failed one, as with Mailspring's [task dependencies](https://foundry376.github.io/Mailspring/classes/Task.html).

**Dependent rescheduling.** Do not predict it in stored data. According to a [Wrike community reply](https://help.wrike.com/hc/en-us/community/posts/1500000294342-Adding-Dependencies), tasks shift but milestones do not. While dragging, mark connected tasks "may move". After acknowledgement, refetch transitive successors at 0, 2 and 10 s.

**Undo.** Unsent: cancel. Sent: enqueue the inverse, expecting the value we set; if the server value differs, ask first. Undo of delete uses `restore=true` **[doc]**. Bulk actions share a `group_id`. Hold comments for 5 s to allow recall. After undoing a move, offer to restore dependents from saved dates.

## 3. Conflicts

There is no conditional update, so check-then-write always leaves a small race. Read before writing when the intent or the base snapshot is older than 30 s, or the field is a description. `updatedDate` has one-second resolution, so it is only a hint; field comparison decides.

With *expected* E, *server* S and *mine* M: S = E → send. S = M → already done. Otherwise it is a conflict:

| Field | Intent under 30 s old | Older (offline) |
|---|---|---|
| Title, status, importance, each custom field | Mine wins; toast shows the replaced value with Undo | Park |
| Schedule group | Same, compared as a whole | Park |
| Assignees, parents, followers | Add/remove merge; no conflict | Same |
| Description | Park, with both versions side by side | Same |
| Rank | Mine wins silently | Same |
| Edit of a deleted task | Park: Restore and apply, or Discard | Same |
| Delete of a changed task | Ask | Ask |

A parked intent leaves the overlay: the view shows the server value and a badge offering "Use mine". Anything without a pending mark is what Wrike has. Tasks carry no "last modified by", so say "changed in Wrike", not by whom.

On acknowledgement or failure, later intents on the same field get the new base as their expected value, so we never conflict with ourselves.

## 4. SQLite

One database per account. WAL mode, one writer connection, read-only connections for views. Require SQLite ≥ 3.51.3, or a patched backport, for the [WAL-reset corruption fix](https://www.sqlite.org/wal.html). Set `synchronous=FULL`: with `NORMAL`, WAL [can lose commits on power failure](https://www.sqlite.org/pragma.html#pragma_synchronous), and the outbox is user data.

```sql
task(lid INTEGER PRIMARY KEY, remote_id TEXT UNIQUE, title, status_lid, importance,
     date_type, start, due, duration, rank, completed, pending INT, stub INT);  -- effective
task_base(lid PRIMARY KEY, updated, fetched_no, acked_no, refetch, missing_since, json); -- server truth
task_folder(folder_lid, task_lid, PRIMARY KEY(folder_lid, task_lid)) WITHOUT ROWID;
task_parent(parent_lid, child_lid, PRIMARY KEY(parent_lid, child_lid)) WITHOUT ROWID;
task_assignee(contact_lid, task_lid, PRIMARY KEY(contact_lid, task_lid)) WITHOUT ROWID;
task_field(task_lid, field_lid, value, PRIMARY KEY(task_lid, field_lid)) WITHOUT ROWID;
dependency(lid PRIMARY KEY, remote_id UNIQUE, pred, succ, type, lag);
folder(lid PRIMARY KEY, remote_id UNIQUE, title, project_json, updated);
folder_closure(ancestor, descendant, PRIMARY KEY(ancestor, descendant)) WITHOUT ROWID;
comment(...); attachment(...); workflow_status(...); contact(...); custom_field(...);
scope(lid PRIMARY KEY, feed, cursor, last_scan, state, interval_s);
outbox(seq INTEGER PRIMARY KEY, mid UNIQUE, group_id, kind, payload, expected,
       state, attempts, next_at, created, error);
outbox_target(seq, lid, field);
tombstone(remote_id PRIMARY KEY, seen);
meta(schema_version, generation, request_no);
CREATE VIRTUAL TABLE search USING fts5(title, body, tokenize='unicode61 remove_diacritics 2', prefix='2 3');
```

**Raw JSON: keep one copy**, in `task_base`. It is the replay base and fills new columns without refetching. Mailspring found JSON in the queried table slows scans, hence a separate one.

| Query | Support |
|---|---|
| Board, table | `folder_closure` → `task_folder` → `task`; add `task_folder(task_lid)`; deduplicate multi-parent tasks; sort tables in memory |
| Gantt | Recursive CTE on `task_parent`; indexes on `child_lid`, `dependency(pred)`, `dependency(succ)` |
| My work | `task_assignee`; partial index `task(due) WHERE completed IS NULL` |
| Search | FTS5 with `rowid = lid`, written by the store; `LIKE` on titles for one-character input |

**Change notification.** The store builds a `ChangeSet` while writing and publishes it after commit. It names tasks and changed fields, folders, memberships and dependencies. SQLite's [`update_hook`](https://www.sqlite.org/c3ref/update_hook.html) skips `WITHOUT ROWID` tables and `REPLACE` deletions. Each view declares its interest (folders, fields), queries affected `lid`s on a reader thread, and splices its model on the GTK main thread. Merge sets for 50 ms. Above 500 tasks, or on queue overflow, send `reset` and requery.

## 5. Invariants and simulation

"Live" means `queued`, `sending` or `uncertain`, plus undiscarded creates.

1. **Convergence.** Once faults and outside edits stop, the outbox is empty, and each root has completed a delta, a confirmed scan and a dependency refresh: base equals server for all mirrored data, and effective equals base.
2. **Projection.** After every commit, `effective(e) = replay(base(e), live intents of e by seq)`.
3. **No lost intent.** Every accepted intent is live, parked or failed, or ended as acknowledged, coalesced into a named intent, or canceled by the user.
4. **Single creation.** At most one server task per `mid` if requests settle within the verify window; otherwise the duplicate is reported.
5. **No silent overwrite.** If the base or pre-write read shows S ≠ E and S ≠ M, a parked conflict or notice exists. Rank is exempt.
6. **Cursor safety.** A cursor never commits without its page's rows; restarting from any commit loses no change that was visible when read.
7. **No regression.** `base.updated` never decreases, and a response dispatched before an acknowledged write never changes that task's base.
8. **Justified removal.** A task is purged only after a bin result, two spaced 403/404 probes, or a probe placing it outside all roots; never from a failed scan, nor while an unresolved intent refers to it.
9. **Field order.** The server receives writes to one (entity, field) in `seq` order.
10. **Resolved references.** No request contains a local ID or precedes an intent it needs.
11. **No flicker.** From enqueue until acknowledgement, park, failure or cancellation, a field shows its newest live value.
12. **Schedule integrity.** No PUT has a duration without the dates that go with it.
13. **Crash safety.** After a crash at any point, restart satisfies 2–12, and no write is resent without verification.
14. **Budget.** At most 320 requests in any 60 s (rate plus burst); none during a 429 pause; P0 never waits behind P1–P3.
15. **Complete notification.** A view updated by change sets equals a fresh query at the same generation.
16. **Undo.** With no outside edits, an intent plus its undo leaves that field unchanged on the server.
17. **Progress.** With a healthy server, no intent stays `sending` or `uncertain` for ever, and the step count is finite.
18. **Isolation.** No request mixes accounts; after logout no file or secret of that account remains.

**Harness.** Follow [Dropbox](https://dropbox.tech/infrastructure/-testing-our-new-sync-engine): one control thread, async work serialized in tests, everything derived from a seed, including hash-map order. They warn that an engine deleting everything also converges; hence 3, 5 and 8. [FoundationDB](https://apple.github.io/foundationdb/testing.html) simulates faults similarly.

- `FakeWrike` reproduces known quirks: one-second timestamps, live offset tokens, bin, erased IDs failing a batch, duration clearing dates, delayed cascades.
- Each **[test]** unknown is a random per-seed switch; the engine must hold either way.
- Faults: lost request, applied then timed out, applied late, duplicated or reordered responses, 429, 5xx, 401, lagging reads, crash at each commit and send, suspend, clock jumps, outside edits, moves, erasure and revoked access mid-walk.
- [`proptest-state-machine`](https://github.com/proptest-rs/proptest/blob/main/book/src/proptest/state-machine.md) shrinks failures; CI stores failing seeds.

## 6. Data safety

- **Files.** Use `$XDG_DATA_HOME/<app>/<account>/`, not the cache directory: the outbox is not disposable. Directories 0700, files 0600, umask set before opening. Attachments go under `$XDG_CACHE_HOME`.
- **Encryption.** Not by default; recommend full-disk encryption. SQLCipher [leaves key storage to the application](https://www.zetetic.net/sqlcipher/database-key-material/); ours would sit in the user's keyring, so it mainly protects copied files and backups.
- **Tokens.** Store them through [`oo7`](https://docs.rs/oo7/latest/oo7/) (Secret Service, or an encrypted file in a sandbox). Never in SQLite, logs, arguments or URLs. Refreshing invalidates the old refresh token **[doc]**, so allow one refresh at a time and save the new pair before using it. Store the API `host` per account.
- **Logout.** If intents are unsent, ask: send, export or discard. Then stop the engine and delete the secret, database, `-wal`, `-shm`, attachments and logs. Do not promise secure erasure. Permanent tokens must be revoked in Wrike's App Console.
- **Expired sign-in** is not logout: keep everything, and resume the outbox only for the same user.
- **Several accounts.** Separate directory, engine and token bucket each, under one shared per-IP cap. Views never join across accounts.

## 7. State machines

```text
intent
  queued       → sending | parked (pre-read differs) | coalesced | canceled
  sending      → acknowledged (2xx) | queued (not sent, 429) | uncertain (timeout, 5xx, crash) | failed (4xx)
  uncertain    → acknowledged (effect found) | queued (absent) | failed (comment absent: "Send again?")
  parked       → queued (new expected value) | discarded
  failed       → queued (retry or edit) | discarded

scope
  new → walking(cursor) → idle(due) → walking | scanning → probing → idle
  any → frozen (root 403/404, mass loss) → walking (user, or successful probe)

engine
  running ⇄ rate_limited(until);  running ⇄ offline;  running ⇄ suspended
  any → needs_sign_in (401) → running (same user)
```

## 8. Modules

```text
model    IDs, Intent, Snapshot, ChangeSet; pure replay() and merge()
wrike    typed requests, JSON, error classification
store    schema, migrations, transactions, readers
sync     engine: pull, push, scheduler, budget (no I/O, no clock)
runtime  thread, HTTP, timers, network and sleep signals, secrets
sim      FakeWrike, virtual clock, fault plan, invariant checks
ui       GTK; depends on model and store readers only
```

```rust
pub enum Event { Start, Timer(TimerId), Intent(Intent), Undo(GroupId), Viewing(Vec<Interest>),
                 Reply(ReqNo, Result<Reply, NetError>), Env(EnvChange) }
pub enum Effect { Send(ReqNo, Request), Abort(ReqNo), Arm(TimerId, Duration), Publish(ChangeSet) }
pub enum NetError { NotSent, Ambiguous, Status { code: u16, error: String, retry_after: Option<Duration> } }

/// Deterministic: time and randomness arrive only through `cx`.
pub trait Engine<S: Store> {
    fn step(&mut self, cx: &mut StepCx, store: &mut S, event: Event) -> Result<Vec<Effect>, StoreError>;
}
pub trait Store {
    type Tx<'a>: StoreTx where Self: 'a;
    /// Recomputes touched effective rows, commits, then returns what changed.
    fn write<R>(&mut self, f: impl FnOnce(&mut Self::Tx<'_>) -> Result<R, StoreError>)
        -> Result<(R, ChangeSet), StoreError>;
}
pub trait StoreTx {
    fn apply_snapshot(&mut self, s: &Snapshot, dispatched: ReqNo) -> Result<Applied, StoreError>;
    fn set_cursor(&mut self, scope: ScopeId, at: ServerTime) -> Result<(), StoreError>;
    fn enqueue(&mut self, i: &Intent) -> Result<Seq, StoreError>;
    fn transition(&mut self, seq: Seq, to: IntentState) -> Result<(), StoreError>;
    fn remove(&mut self, lid: Lid, why: RemovalProof) -> Result<(), StoreError>;
}
pub trait Reader: Send {
    fn query(&self, q: &ViewQuery) -> Result<Rows, StoreError>;
    fn rows(&self, q: &ViewQuery, only: &[Lid]) -> Result<Rows, StoreError>;
}
pub trait Remote: Send + Sync {
    fn send(&self, r: Request) -> impl Future<Output = Result<Reply, NetError>> + Send;
}
pub trait Secrets {
    fn load(&self, a: &AccountKey) -> Result<Option<Tokens>, SecretError>;
    fn replace(&self, a: &AccountKey, t: &Tokens) -> Result<(), SecretError>;
    fn delete(&self, a: &AccountKey) -> Result<(), SecretError>;
}
pub struct ChangeSet { pub generation: u64, pub tasks: Vec<(Lid, FieldMask)>,
    pub folders: Vec<Lid>, pub membership: Vec<(Lid, Lid)>, pub dependencies: Vec<Lid>, pub reset: bool }
```

`RemovalProof` can only be built from the evidence in invariant 8.

## 9. Decisions and open tests

| Decision | Rejected | Why |
|---|---|---|
| `updatedDate` keyset walk plus ID scan | Offset tokens; delta only | Skips; blind to moves and erasure |
| Per-root deltas | Webhooks | Need a public HTTPS receiver; revisit with a relay |
| Materialized effective rows | `COALESCE` views; overlay in memory | Indexes stay usable; one source for all views |
| Intents with expected values | Dirty flags; whole-row PUT | Overwrites others' fields; no ordering |
| Field-level rules, park stale edits | CRDT; always last-write-wins | Server cannot merge; silent loss |
| Stable local integer IDs | Replace temporary IDs after create | No rewriting in views or outbox |
| Verify uncertain writes | Blind retry; never retry | Duplicates; lost work |
| No predicted cascades | Local scheduler | Would differ from Wrike's |
| Explicit change sets | `update_hook`; requery everything | Gaps; slow |
| Engine thread in the app | Daemon | Simpler |
| Step function without I/O | Async tasks under a simulated runtime | Fewer states |
| Unencrypted, 0600 | SQLCipher by default | Little gain with a local key |

**Sandbox tests before building push**, in order of impact:

1. Are `updatedDate` bounds inclusive, and is ascending sort honored with `descendants` and `subTasks`? If not: tokens, longer overlap and hourly scans.
2. Does the metadata filter find a new task at once? If not: match on title, author and creation time, then ask.
3. Do dependency edits, parent moves, folder moves, comments and restores bump `updatedDate`?
4. When do cascaded dates appear, and do they bump `updatedDate`?
5. Does account-wide `/tasks?updatedDate` cover everything visible? If so, it can replace all per-root deltas and reveal move-outs.
6. Do ID lists of 1,000 work (documented) or only 100 (used so far)?
7. Does a 429 carry `Retry-After`?
