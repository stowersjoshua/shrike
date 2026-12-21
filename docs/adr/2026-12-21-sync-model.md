# Server state plus an outbox

**Decision.** The store keeps the last known server state and a durable queue of the user's edits.
What views see is the server state with the live edits replayed on top, recomputed in the same transaction.
The engine is a deterministic step function without I/O. Full design: `docs/research/sync-engine.md`.

**Changes to that design after probing the live API** (`docs/research/wrike-api.md`, section 21):

- One account-wide task delta replaces per-space deltas. ID scans still run per synced space.
- Fetch by id in groups of at most 400.
- Load the workflows of each space, not only the account's.

**Why.** Wrike has no change feed, no conditional writes and no idempotency keys, so correctness has to
come from recorded intent, checking uncertain results by reading, and periodic scans.

**Enforced by** the invariants in the `sync` simulation tests.
