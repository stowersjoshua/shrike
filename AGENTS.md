# shrike

A fast native Linux client for Wrike: Rust, GTK 4 and libadwaita, with a local SQLite cache.
**Goal:** the owner never has to open Wrike's slow web app for daily work. Every view opens
instantly from local data, edits show at once, and nothing the user typed is ever lost.

## Work loop

1. Read your task in `docs/tasks/<slug>.toml`, the capability it names in `docs/capabilities/`,
   and only the ADRs and research it lists. Do that task and nothing else.
2. Change only files matched by the task's `owns`. If you need something outside, stop and report it.
3. `./dev/run cargo xtask check` while working. The host has no GTK headers; always use `./dev/run`.
4. `./dev/run cargo xtask shot <scene>` renders a PNG of a scene. For any visual change, look at it.
5. Commit, push your branch, then land with `cargo xtask land` (on the host; it calls `./dev/run`).

If a document and existing code disagree, follow the code and report the conflict.
If a task is impossible or a criterion is wrong, say so and stop. That is a good result;
weakening a test is not.

## Non-negotiable

- **No attribution.** The owner is the only author. Never credit an AI, model or tool in commits,
  pull requests, code or documents: no co-author lines, no "generated with". A hook enforces it.
- **No real Wrike data** in the repository: no names, ids, tokens, screenshots or recorded responses.
  Use the invented data in the `demo` crate. Never call the live API from tests.
- **Only the documented Wrike API** (`docs/research/wrike-api.md`). Never the web app's internal calls.
- **Never block the main thread.** No SQL, file or network I/O in UI crates; go through `model::Backend`.
- **User edits are durable before they look saved.** Never drop, overwrite or resend one silently.
- An original design that follows the GNOME guidelines. Do not imitate Wrike's look or branding.

## Map

| Crate | Job | May use GTK |
|---|---|---|
| `model` | Entities, `Edit`, filters, the `Backend` trait. The contract between all crates | no |
| `demo` | Invented data set and an in-memory `Backend` for UI work and golden images | no |
| `api` | Typed Wrike requests and responses, HTTP, error classes | no |
| `store` | SQLite: server state, outbox, effective rows, search | no |
| `sync` | Deterministic engine that decides what to fetch and send | no |
| `sim` | Fake Wrike server with fault injection | no |
| `runtime` | The real `Backend`: threads, timers, secrets, wiring | no |
| `timeline` | Gantt geometry, hit testing, dragging, critical path | no |
| `mcp` | Lets agents in over MCP: the protocol, the tools, and what each agent may do | no |
| `markup` | Wrike's HTML dialect to a document tree and back | no |
| `spelling` | Finds wrong words with the system's dictionaries, suggests others, learns new ones | no |
| `ui-*` | One crate per view, plus `ui-kit` for shared widgets and styles | yes |
| `app` | The binary: window, navigation, actions, preferences | yes |

Decisions are in `docs/adr/`, background in `docs/research/`.
Building a view? Read `docs/guides/ui-views.md` first. Changing `model` affects everyone:
only a task that owns it may do so.

## Style

- American English everywhere: app text, names, comments, documents, commits. Dates read "Jan 28". `typos` checks
  spelling. Only values fixed by Wrike keep theirs, such as the status group `"Cancelled"` on the wire.
- Plain words in names, comments and messages. A comment says why, not what.
- Errors shown to the user say what happened and what to do next.
- Test behavior at the crate's public surface. Name capability tests `cap_<capability>__<criterion>_…`.
- UI is written in Rust with builders, no template files (`docs/adr/2026-12-21-ui-in-rust.md`).
