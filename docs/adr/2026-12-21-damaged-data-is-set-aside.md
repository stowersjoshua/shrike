# Damaged data is moved aside, and an account ends with its token

**Decision.** Data that cannot be opened is moved as a whole to `set-aside/` next to the accounts, by the
user's choice, and nothing deletes it. Signing out removes the token first and the data afterward. If the
database is deleted or replaced while it is open, the writer stops and every later edit gets an error.

**Why.** The old database can hold edits that Wrike does not have, so neither a new start nor signing out may
delete it silently. A keyring can refuse or be dismissed; with the token first, a sign-out that fails or is
interrupted there loses nothing. SQLite keeps writing to a file that has lost its name, and would call edits
saved that nobody finds again. Opening a new database in the same process is not safe while readers have the
old one, because SQLite shares its lock and memory files between connections.

**Consequences.** The interface shows where the old data is (`Accounts::kept_aside`), also after signing out,
because it contains private text. Downloads, pasted files and keyring answers that come too late are dropped,
so that signing out leaves nothing behind.

**Enforced by** `runtime::tests::disk`, `runtime::tests::leaving`.
