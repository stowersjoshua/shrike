# News is noticed in the store and given out once

**Decision.** `store` decides what is news for the user, a new assignment or a comment that mentions
them, in the same transaction that stores it, and keeps it in a table. `Backend::take_news` takes it
out of there, and `app` shows it. What is taken is never given out again.

**Why.** Only the store sees a task before and after an answer from Wrike, so a repeated page, a full
resync or a restart changes nothing and is no news. An `Event` would be simpler, but events are
dropped when a window is slow, reach every subscriber, and are lost in a crash.

A task that the store knows is news when the user becomes an assignee. One that it does not know is
news only if Wrike changed it after its space was first complete. So neither the first sync nor a
space that is added later floods the desktop. Settings only hide: nothing is told late when a switch
is turned on again.

**Consequences.** After a crash between taking and showing, a notification is missing rather than
shown twice. Notifications are withdrawn when the program ends, because on most desktops a click is
only a signal to a running program. For the same reason there is no service file for D-Bus: it would
start the program without the click.

The API does not tell everything, so some of it is told too often or not at all:

- It does not say who assigned a task that already existed. Assigning oneself in Wrike's web app
  notifies, and the text names nobody. What was done here, and tasks and comments the user wrote
  themselves, never notify.
- A mention that is added to an old comment by editing it is not noticed.
- Times are compared between this computer and Wrike. The store allows a minute; if the clock is
  further off, the first news of a space can be missing or too much.
- A task that others change while its space is loaded for the first time, or that they move in from a
  space that is not synced, can look new.

**Enforced by** the tests named `cap_notifications__once_…` in `store`, `runtime` and `app`, and the
check `what_the_user_does_is_no_news` for every `Backend`.
