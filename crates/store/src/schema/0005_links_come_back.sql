-- The links that a deletion of the user cuts in Wrike. Undoing that deletion makes them again.
-- `deletion` is the edit, and `went` the task that it takes away: its own or a subtask.
-- `is_sure` is 0 if somebody else may have removed the link.
-- `is_undone` is 1 if the deletion was undone and the link is not there yet. It may have to wait
-- for the task at its other end.
CREATE TABLE cut_link(
  link INTEGER NOT NULL, deletion INTEGER NOT NULL REFERENCES outbox(seq),
  went INTEGER NOT NULL,
  is_sure INTEGER NOT NULL, is_undone INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY(link, deletion)) STRICT, WITHOUT ROWID;
CREATE INDEX cut_link_deletion ON cut_link(deletion);
-- Which tasks are below which others in Wrike, also those that are not shown. `parent` is Wrike's
-- id, because the parent task may not be loaded yet.
CREATE TABLE subtask(
  child INTEGER NOT NULL, parent TEXT NOT NULL,
  PRIMARY KEY(child, parent)) STRICT, WITHOUT ROWID;
CREATE INDEX subtask_parent ON subtask(parent);
INSERT INTO subtask(child, parent)
  SELECT DISTINCT t.lid, told.value FROM task_base t JOIN json_each(t.json, '$.superTaskIds') told
  WHERE told.value IS NOT NULL;
-- For a new link: 1 if it comes back with a task and must not surprise anybody, 3 if it also is not
-- certain that the user wants it, 2 if the user has decided about it since. 0 for every other edit.
ALTER TABLE outbox ADD COLUMN returns INTEGER NOT NULL DEFAULT 0;
-- With `insisted`: counts up each time, because several edits can count again after one action.
ALTER TABLE outbox ADD COLUMN insisted_no INTEGER NOT NULL DEFAULT 0;
UPDATE outbox SET insisted_no = 1 WHERE insisted IS NOT NULL;
