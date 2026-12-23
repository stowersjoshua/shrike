# Each picture in a description has its own answer

**Decision.** This adds to `2026-12-23-pictures-are-files-of-the-task.md`:

- **One picture never takes the others away.** `Backend::pictures` answers for each address: the file, "not a
  file of this task", or why it could not be asked now. What was learned earlier needs neither the network nor
  a wait for a question that is on its way.
- **Numbers that Wrike does not know** are missing in its answer. They are remembered until the application
  ends. One number above 2147483647 makes Wrike refuse the whole list, so such a number is never sent.
- **A picture that is shown counts as a file that was opened.** It is fetched on a metered connection too, and
  stays as long as other opened files. Above 2 MB, the small picture of it is shown until the user opens it.
- **Two are fetched and read at a time.** After a failure they are tried again when the connection is back, or
  after a while: 20 seconds at first, then twice as long each time.

**Why.** A review found that one deleted attachment would have hidden every other picture of the text while
offline, and that a single refused download would have left a gap until the task was opened again.

**Not chosen.** Fetching pictures by the rules for files fetched ahead: a text with gaps on a metered connection
is worse than a few hundred kilobytes.

**Enforced by** the tests of the criterion `pictures` in `runtime` and `ui-detail`.
