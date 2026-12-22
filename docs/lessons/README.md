# Lessons

A mistake gets an entry here when it happens the **second** time. The first time, fix it and add a
`Lesson:` trailer to the commit. One file per lesson, `docs/lessons/<slug>.toml`:

```toml
lesson = "Compare revisions in the store, not in callers"
evidence = ["1a2b3c4", "5d6e7f8"]     # commits where it went wrong or was fixed
enforced_by = "test store::keeps_newer_rows"   # or "unenforced"
retest_by = "2027-03-21"              # 90 days ahead
```

Prefer, in this order: a type that makes the mistake impossible, a lint, a test, a better error
message, a line in the crate's AGENTS.md, a line in the root AGENTS.md.

`cargo xtask garden` lists lessons whose date has passed. Undo the rule and try the work that failed; if
it no longer goes wrong, delete the rule and the lesson.
