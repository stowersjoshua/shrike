-- What the user is still to be told, and what is needed to tell everything only once.

-- Whether the user was assigned when Wrike last told us, or since our own write that did it. Null
-- if nobody told. Unlike `json` it outlives the removal of the task, so that a task that comes back
-- is no news.
ALTER TABLE task_base ADD COLUMN mine INTEGER;
UPDATE task_base SET mine = EXISTS (
  SELECT 1 FROM json_each(task_base.json, '$.responsibleIds')
  WHERE value = (SELECT c.remote_id FROM meta m JOIN contact c ON c.lid = m.value
                 WHERE m.key = 'me'))
WHERE json_type(json, '$.responsibleIds') IS NOT NULL;

-- Since when a space is complete, so that what turns up there is new. `space` 0 is the account as
-- a whole: without that row the first sync is not over.
CREATE TABLE watched(space INTEGER PRIMARY KEY, since INTEGER NOT NULL) STRICT;

-- Waits to be told, and is deleted by that. `comment` is 0 for an assignment.
CREATE TABLE news(
  id INTEGER PRIMARY KEY AUTOINCREMENT, task INTEGER NOT NULL, comment INTEGER NOT NULL,
  UNIQUE(task, comment)) STRICT;
