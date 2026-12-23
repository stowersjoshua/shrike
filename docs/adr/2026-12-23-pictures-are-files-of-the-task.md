# Pictures in descriptions are files of the task

**Decision.** A picture in a description is shown only if its address names a file of the same task. The file
comes through the API and the local copies, like any other file.

- **The address is only read, never asked for.** Wrike writes one of its own storage, such as
  `https://storage-gcp.www.wrike.com/filemeta/thumb800/F123456.A12345`, `//storage.www.wrike.com/filemeta/…`
  with a name behind it, or `/attachments/123456/name.png`. The number after `F`, or after `attachments`, is the
  old number of the attachment.
- **`GET /ids` with `ApiV2Attachment`** turns such numbers into ids. The answer never changes, so it is kept,
  and the pictures are there offline as well.
- **The id has to be one of the task's files.** Otherwise there is only a mark in the place of the picture. The
  same goes for pictures on other servers: asking for them would tell their owner who reads the task.
- **The markup is not touched.** Editing a description writes its pictures back as they came.
- The size limits and the time that files stay are those of files.

**Why.** A description that says "see the picture" was of no use without it.

**Checked** on 2026-12-23 with the owner's account, only by reading: every picture of Wrike's in the
descriptions had such an address, every number was turned into an id, and every id was a current file of the task.

**Not chosen.** Asking Wrike's storage directly: that is not part of the API and needs the login of the web
app. Finding the file by its name: most addresses have none.

**Enforced by** the tests of the criterion `pictures` in `runtime` and `ui-detail`.
