-- What the user saw of a task when deleting it: pairs of slot and value. If somebody changed the
-- task since, the user is asked first. Null for every other edit.
ALTER TABLE outbox ADD COLUMN saw TEXT;
-- The newest action there was when the user wanted this edit although Wrike has something else, or
-- when an undo brought it back. From then on it counts as made at that time.
ALTER TABLE outbox ADD COLUMN insisted INTEGER;
