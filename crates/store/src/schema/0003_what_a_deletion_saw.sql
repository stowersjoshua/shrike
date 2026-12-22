-- What the user saw of a task when deleting it: pairs of slot and value. If somebody changed the
-- task since, the user is asked first. Null for every other edit.
ALTER TABLE outbox ADD COLUMN saw TEXT;
