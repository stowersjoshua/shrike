-- The links that a deletion of the user cuts in Wrike. `deletion` is that edit.
-- `is_doubtful` is 1 once somebody else may have made or removed the link, or its tasks.
-- `undo` is the action that wants the link back. As long as the row is there, Wrike does not have
-- the link yet, for example because the task at its other end is still deleted.
CREATE TABLE cut_link(
  link INTEGER NOT NULL REFERENCES link_base(lid),
  deletion INTEGER NOT NULL REFERENCES outbox(seq),
  is_doubtful INTEGER NOT NULL, undo INTEGER REFERENCES batch(id),
  PRIMARY KEY(link, deletion)) STRICT, WITHOUT ROWID;
CREATE INDEX cut_link_deletion ON cut_link(deletion);
CREATE INDEX cut_link_undo ON cut_link(undo);
-- Which tasks are below which others in Wrike, also those that are not shown. `parent` is Wrike's
-- id, because the parent task may not be loaded yet.
CREATE TABLE subtask(
  child INTEGER NOT NULL, parent TEXT NOT NULL,
  PRIMARY KEY(child, parent)) STRICT, WITHOUT ROWID;
CREATE INDEX subtask_parent ON subtask(parent);
INSERT INTO subtask(child, parent)
  SELECT DISTINCT t.lid, told.value FROM task_base t JOIN json_each(t.json, '$.superTaskIds') told
  WHERE told.value IS NOT NULL;
-- For a new link: 1 if it comes back with a task and must not surprise anybody, 2 if the user has
-- said since that they want it, 3 if they also know that it moves a task. 0 for every other edit.
ALTER TABLE outbox ADD COLUMN returns INTEGER NOT NULL DEFAULT 0;
-- For deleting and restoring a task: when Wrike's own answer said that this edit did it, or 0 if it
-- certainly did not arrive. Not known for one that was sent, but whose answer was lost.
ALTER TABLE outbox ADD COLUMN answered INTEGER;
-- With `insisted`: counts up each time, because several edits can count again after one action.
ALTER TABLE outbox ADD COLUMN insisted_no INTEGER NOT NULL DEFAULT 0;
UPDATE outbox SET insisted_no = 1 WHERE insisted IS NOT NULL;
-- Deletions that are not settled may cut links, or have cut them already. Those that are still to
-- leave note them once more when they do. Nobody has looked at the others right before, so the user
-- is asked. A link that is in doubt can have been cut by a deletion that is on its way.
INSERT INTO cut_link(link, deletion, is_doubtful)
  SELECT l.lid, o.seq, 1 FROM outbox o
  JOIN link_base l ON (l.state = 1 OR l.refetch = 1) AND o.entity IN (l.predecessor, l.successor)
  WHERE o.state <= 4 AND o.entity_kind = 0 AND o.edit ->> '$.DeleteTask' IS NOT NULL;
