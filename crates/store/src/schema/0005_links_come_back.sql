-- The deletion of the user that took a link along in Wrike, while that is not made up for. Undoing
-- it makes the link again.
ALTER TABLE link_base ADD COLUMN cut INTEGER;
CREATE INDEX link_base_cut ON link_base(cut) WHERE cut IS NOT NULL;
-- For a new link: 1 if it comes back with a task and must not surprise anybody, 2 if the user has
-- decided about it since, 0 for every other edit.
ALTER TABLE outbox ADD COLUMN returns INTEGER NOT NULL DEFAULT 0;
-- With `insisted`: counts up each time, because several edits can count again after one action.
ALTER TABLE outbox ADD COLUMN insisted_no INTEGER NOT NULL DEFAULT 0;
UPDATE outbox SET insisted_no = 1 WHERE insisted IS NOT NULL;
