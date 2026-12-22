# Server state plus an outbox

**Decision.** The store keeps the last known server state and a durable queue of the user's edits.
What views see is the server state with the live edits replayed on top, recomputed in the same transaction.
The engine is a deterministic step function without I/O. Full design: `docs/research/sync-engine.md`.

**Changes to that design after probing the live API** (`docs/research/wrike-api.md`, section 21):

- One account-wide task delta replaces per-space deltas. ID scans still run per synced space.
- Fetch by id in groups of at most 400.
- Load the workflows of each space, not only the account's.
- The task delta does not report new links (section 22), so links made elsewhere are found by a periodic scan
  that reads `dependencyIds` for each synced space.
- All spaces are synced unless the user leaves some out. A real account of 7,400 tasks loads completely in
  under 8 seconds, so choosing what to keep is an option, not a step of the setup.
- An uncertain create is checked with the `metadata` filter before it is sent again.

**Why.** Wrike has no change feed, no conditional writes and no idempotency keys, so correctness has to
come from recorded intent, checking uncertain results by reading, and periodic scans.

**Enforced by** the invariants in the `sync` simulation tests.
