-- Data that cannot be recomputed: what Wrike told us, and what the user did.
-- `lid` is the local id that the rest of the application uses. AUTOINCREMENT, because an id must
-- never be used again for something else.

CREATE TABLE meta(key TEXT PRIMARY KEY, value ANY) STRICT, WITHOUT ROWID;
CREATE TABLE local_value(key TEXT PRIMARY KEY, value TEXT NOT NULL) STRICT, WITHOUT ROWID;
CREATE TABLE feed(name TEXT PRIMARY KEY, state TEXT NOT NULL) STRICT, WITHOUT ROWID;

-- `json` columns hold Wrike's answers, merged field by field.

-- Reference data. `json` is null for an id that something refers to but that was never loaded.
CREATE TABLE folder(
  lid INTEGER PRIMARY KEY AUTOINCREMENT, remote_id TEXT NOT NULL UNIQUE, json TEXT) STRICT;
CREATE TABLE folder_edge(
  parent INTEGER NOT NULL, child INTEGER NOT NULL, pos INTEGER NOT NULL,
  PRIMARY KEY(parent, child)) STRICT, WITHOUT ROWID;
CREATE INDEX folder_edge_child ON folder_edge(child);
CREATE TABLE contact(
  lid INTEGER PRIMARY KEY AUTOINCREMENT, remote_id TEXT NOT NULL UNIQUE, json TEXT) STRICT;
CREATE TABLE workflow(
  lid INTEGER PRIMARY KEY AUTOINCREMENT, remote_id TEXT NOT NULL UNIQUE, json TEXT) STRICT;
CREATE TABLE status(
  lid INTEGER PRIMARY KEY AUTOINCREMENT, remote_id TEXT NOT NULL UNIQUE,
  grp INTEGER NOT NULL, json TEXT) STRICT;
CREATE TABLE field(
  lid INTEGER PRIMARY KEY AUTOINCREMENT, remote_id TEXT NOT NULL UNIQUE, json TEXT) STRICT;
CREATE TABLE item_type(
  lid INTEGER PRIMARY KEY AUTOINCREMENT, remote_id TEXT NOT NULL UNIQUE, json TEXT) STRICT;

-- `state`: 0 unknown to the server or never loaded, 1 present, 2 in the recycle bin, 3 gone.
-- `fetched_no` and `acked_no` are request numbers: when the content was asked for, and the last
-- number given out when a write was confirmed. Answers to older requests must not be applied.
CREATE TABLE task_base(
  lid INTEGER PRIMARY KEY AUTOINCREMENT, remote_id TEXT UNIQUE,
  state INTEGER NOT NULL DEFAULT 0,
  updated INTEGER,
  fetched_no INTEGER NOT NULL DEFAULT 0,
  acked_no INTEGER NOT NULL DEFAULT 0,
  refetch INTEGER NOT NULL DEFAULT 0,
  missing_since INTEGER,
  loaded INTEGER NOT NULL DEFAULT 0,     -- bits: 1 comments, 2 attachments, 4 approvals
  json TEXT) STRICT;
CREATE INDEX task_base_refetch ON task_base(lid) WHERE refetch = 1;
CREATE TABLE link_base(
  lid INTEGER PRIMARY KEY AUTOINCREMENT, remote_id TEXT UNIQUE,
  state INTEGER NOT NULL DEFAULT 0,
  fetched_no INTEGER NOT NULL DEFAULT 0,
  acked_no INTEGER NOT NULL DEFAULT 0,
  refetch INTEGER NOT NULL DEFAULT 0,
  predecessor INTEGER, successor INTEGER, kind INTEGER, lag INTEGER) STRICT;
CREATE INDEX link_base_predecessor ON link_base(predecessor);
CREATE INDEX link_base_successor ON link_base(successor);
CREATE INDEX link_base_refetch ON link_base(lid) WHERE refetch = 1;
CREATE TABLE comment_base(
  lid INTEGER PRIMARY KEY AUTOINCREMENT, remote_id TEXT UNIQUE,
  state INTEGER NOT NULL DEFAULT 0,
  edited INTEGER NOT NULL DEFAULT 0,     -- Wrike does not tell; set when the text changes
  fetched_no INTEGER NOT NULL DEFAULT 0,
  acked_no INTEGER NOT NULL DEFAULT 0,
  task INTEGER, json TEXT) STRICT;
CREATE INDEX comment_base_task ON comment_base(task);
CREATE TABLE attachment_base(
  lid INTEGER PRIMARY KEY AUTOINCREMENT, remote_id TEXT UNIQUE,
  state INTEGER NOT NULL DEFAULT 0,
  fetched_no INTEGER NOT NULL DEFAULT 0,
  acked_no INTEGER NOT NULL DEFAULT 0,
  task INTEGER, json TEXT) STRICT;
CREATE INDEX attachment_base_task ON attachment_base(task);
CREATE TABLE approval(
  lid INTEGER PRIMARY KEY AUTOINCREMENT, remote_id TEXT NOT NULL UNIQUE,
  task INTEGER NOT NULL, json TEXT) STRICT;
CREATE INDEX approval_task ON approval(task);

-- One user action; its id is the undo token.
CREATE TABLE batch(
  id INTEGER PRIMARY KEY AUTOINCREMENT, label TEXT NOT NULL, created INTEGER NOT NULL,
  undone_by INTEGER) STRICT;
CREATE INDEX batch_undone ON batch(undone_by) WHERE undone_by IS NOT NULL;

-- `seen` is the value the user saw when editing; undo returns to it.
-- `expected` is the value the server must still have for the edit to go through unasked.
-- `rank` and `status` are guesses for display, for moves and new tasks. They are never sent.
-- `replaced_by` names the edit that carries this one's effect after coalescing. For the restore of
-- a task that was never sent, it names the delete that was taken back.
-- `sent_upto` is the newest edit there was when this one was sent for the first time.
CREATE TABLE outbox(
  seq INTEGER PRIMARY KEY AUTOINCREMENT,
  batch INTEGER NOT NULL REFERENCES batch(id),
  entity_kind INTEGER NOT NULL, entity INTEGER NOT NULL, slot TEXT NOT NULL,
  edit TEXT NOT NULL, seen TEXT NOT NULL, expected TEXT NOT NULL,
  rank TEXT, status INTEGER,
  state INTEGER NOT NULL,
  replaced_by INTEGER, canceled_by INTEGER, sent_upto INTEGER,
  attempts INTEGER NOT NULL DEFAULT 0, next_at INTEGER, created INTEGER NOT NULL,
  problem TEXT) STRICT;
CREATE INDEX outbox_batch ON outbox(batch);
CREATE INDEX outbox_slot ON outbox(entity_kind, entity, slot, seq);
CREATE INDEX outbox_state ON outbox(state) WHERE state <= 4;
CREATE INDEX outbox_replaced ON outbox(replaced_by) WHERE replaced_by IS NOT NULL;
CREATE INDEX outbox_canceled ON outbox(canceled_by) WHERE canceled_by IS NOT NULL;
-- Everything an edit names. `own` marks the tasks that show it as theirs.
CREATE TABLE outbox_target(
  kind INTEGER NOT NULL, lid INTEGER NOT NULL, seq INTEGER NOT NULL REFERENCES outbox(seq),
  own INTEGER NOT NULL,
  PRIMARY KEY(kind, lid, seq)) STRICT, WITHOUT ROWID;
CREATE INDEX outbox_target_seq ON outbox_target(seq);
