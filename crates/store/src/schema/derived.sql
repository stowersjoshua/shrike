-- What views read: server state with the user's edits applied. Everything here is computed from
-- the other tables, so it is dropped and rebuilt instead of migrated.

-- Lists of ids are comma-separated text. Dates are readable numbers: 20260302090000.
CREATE TABLE task(
  lid INTEGER PRIMARY KEY, title TEXT NOT NULL, status INTEGER NOT NULL,
  importance INTEGER NOT NULL,
  schedule INTEGER NOT NULL, start INTEGER, due INTEGER, duration INTEGER, weekends INTEGER,
  assignees TEXT NOT NULL, folders TEXT NOT NULL, parents TEXT NOT NULL,
  rank TEXT NOT NULL, author INTEGER,
  created INTEGER NOT NULL, updated INTEGER NOT NULL, completed INTEGER,
  fields TEXT, item_type INTEGER, attachment_count INTEGER NOT NULL,
  comment_count INTEGER NOT NULL, recurring INTEGER NOT NULL,
  permalink TEXT, sync INTEGER NOT NULL) STRICT;
CREATE INDEX task_rank ON task(rank);
-- Lets the open tasks be counted without reading the wide rows.
CREATE INDEX task_status ON task(status);
CREATE TABLE task_text(
  lid INTEGER PRIMARY KEY, followers TEXT NOT NULL, description TEXT NOT NULL) STRICT;
-- Folders that hold the task directly or through any of its parent tasks.
CREATE TABLE task_home(
  folder INTEGER NOT NULL, task INTEGER NOT NULL,
  PRIMARY KEY(folder, task)) STRICT, WITHOUT ROWID;
CREATE INDEX task_home_task ON task_home(task);
CREATE TABLE task_parent(
  parent INTEGER NOT NULL, child INTEGER NOT NULL,
  PRIMARY KEY(parent, child)) STRICT, WITHOUT ROWID;
CREATE TABLE task_assignee(
  contact INTEGER NOT NULL, task INTEGER NOT NULL,
  PRIMARY KEY(contact, task)) STRICT, WITHOUT ROWID;
CREATE TABLE folder_closure(
  ancestor INTEGER NOT NULL, descendant INTEGER NOT NULL,
  PRIMARY KEY(ancestor, descendant)) STRICT, WITHOUT ROWID;
CREATE INDEX folder_closure_descendant ON folder_closure(descendant);
CREATE TABLE link(
  lid INTEGER PRIMARY KEY, predecessor INTEGER NOT NULL, successor INTEGER NOT NULL,
  kind INTEGER NOT NULL, lag INTEGER NOT NULL) STRICT;
CREATE INDEX link_predecessor ON link(predecessor);
CREATE INDEX link_successor ON link(successor);
CREATE TABLE comment(
  lid INTEGER PRIMARY KEY, task INTEGER NOT NULL, author INTEGER, created INTEGER NOT NULL,
  edited INTEGER NOT NULL, markup TEXT NOT NULL, reply_to INTEGER, sync INTEGER NOT NULL) STRICT;
CREATE INDEX comment_task ON comment(task);
CREATE TABLE attachment(
  lid INTEGER PRIMARY KEY, task INTEGER NOT NULL, name TEXT NOT NULL, name_key TEXT NOT NULL,
  content_type TEXT, size INTEGER, author INTEGER, created INTEGER NOT NULL,
  version INTEGER NOT NULL, sync INTEGER NOT NULL) STRICT;
CREATE INDEX attachment_task ON attachment(task);

-- Every title is looked at in a search. A table of its own, because reading it is several times
-- faster than reading `task`.
CREATE TABLE task_title(
  lid INTEGER PRIMARY KEY, closed INTEGER NOT NULL, title TEXT NOT NULL) STRICT;
CREATE VIRTUAL TABLE search_task USING fts5(
  title, body, tokenize = 'unicode61 remove_diacritics 2', prefix = '2 3');
CREATE VIRTUAL TABLE search_comment USING fts5(
  body, tokenize = 'unicode61 remove_diacritics 2', prefix = '2 3');
