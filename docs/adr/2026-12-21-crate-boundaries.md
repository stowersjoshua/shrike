# Two halves joined by one trait

**Decision.** The interface and the data side are separate groups of crates that share only `model`.
`model::Backend` is the single door between them. Only `ui-*` and `app` link GTK.

**Why.** Several people work at once, and most logic can then be tested without a display. The UI is
developed against `demo`, the engine against `sim`, and neither waits for the other.

**Consequences.** `demo::DemoBackend` and `runtime::LocalBackend` must behave the same; both run the
suite in `model::conformance`. Views hold a `TaskSet` in memory and filter it with pure functions, which is
fine because one folder has thousands of tasks, not millions.

**Enforced by** `cargo xtask check arch`.
