# A missing database is reported, not replaced

**Decision.** If an account is there but its database is gone or empty, the start fails with
`AccountError::Missing`, and nothing is created or changed. The user can put a copy back and try again, start
again without it, or sign out. What is left in the directory is set aside like damaged data.

**Why.** The database had the edits that Wrike does not have, so a new one that looks complete would hide a
loss. The user may only have moved the file, or have a backup. SQLite also deletes the log of an empty
database when it opens it, and the last edits can be in that log.

**Consequences.** An account without a database is normal right after signing in and after data was set aside.
A file `no-data-yet` says so, and it goes away as soon as the database has been opened once. If it cannot be
removed, only this warning is lost.

**Enforced by** `runtime::tests::disk`, and `runtime::tests::leaving`, which kills the process while it signs in.
