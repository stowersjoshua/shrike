# The latest release on GitHub announces new versions

**Decision.** When Shrike starts, and then every 12 hours, it asks GitHub for the latest release of this
repository. If that is newer than the running version, a bar in the window says so. It leads to a dialog with
the first paragraph of the release notes and the command that installs it.

- **Only what can be installed is announced.** A release is published without being marked as the latest one.
  `dev/copr` marks it when COPR has built it. Before that, `dnf` would find nothing.
- **Nothing about the user is sent:** one request without a login, an id or the version in use. GitHub sees the
  address of the computer, as with any web page. The preferences can switch it off.
- **Little is taken from the answer:** the number of the version, and a short text that is shown as plain text.
  The address of the release page is made here from the number.
- **It never gets in the way.** A failure is silent and tried again an hour later. "Skip this version" is
  remembered until there is a newer one; "Later" lasts until the next start.
- **Shrike does not install anything itself.** That needs the password of an administrator and is the job of
  the package manager.
- The demo and the simulator ask nobody.

**Why.** `dnf upgrade` brings new versions, but nobody knows that there is something new to have, or what.

**Not chosen.** A desktop notification: it would say the same at every start, and the window is there anyway.
Asking COPR: it is slower, is down more often, and has no text about what is new. Asking `dnf`: its data can
be days old, and a new version of the package manager could break it.

**Enforced by** the tests of the capability `updates` in `runtime` and `app`.
