-- Folders that the user makes have no id in Wrike until they arrive there, so `remote_id` can be
-- null. The other columns mean the same as in `task_base`. A deleted folder keeps its `json`, and
-- its edges, because that is what a restore brings back.
CREATE TABLE new_folder(
  lid INTEGER PRIMARY KEY AUTOINCREMENT, remote_id TEXT UNIQUE,
  state INTEGER NOT NULL DEFAULT 0,
  updated INTEGER,
  fetched_no INTEGER NOT NULL DEFAULT 0,
  acked_no INTEGER NOT NULL DEFAULT 0,
  json TEXT) STRICT;
INSERT INTO new_folder(lid, remote_id, state, json)
  SELECT lid, remote_id, json IS NOT NULL, json FROM folder;
-- An id must never be used again, also if the last folders are gone.
INSERT INTO sqlite_sequence(name, seq)
  SELECT 'new_folder', 0 WHERE NOT EXISTS (SELECT 1 FROM sqlite_sequence WHERE name = 'new_folder');
UPDATE sqlite_sequence
  SET seq = max(seq, ifnull((SELECT seq FROM sqlite_sequence WHERE name = 'folder'), 0))
  WHERE name = 'new_folder';
DROP TABLE folder;
ALTER TABLE new_folder RENAME TO folder;

-- Edits that wait now also name the folders that have to be in Wrike before them.
INSERT OR IGNORE INTO outbox_target(kind, lid, seq, own)
  SELECT 4, coalesce(edit ->> '$.AddFolder[1]', edit ->> '$.RemoveFolder[1]',
                     edit ->> '$.CreateTask.folder'), seq, 0
  FROM outbox
  WHERE coalesce(edit ->> '$.AddFolder[1]', edit ->> '$.RemoveFolder[1]',
                 edit ->> '$.CreateTask.folder') IS NOT NULL;
