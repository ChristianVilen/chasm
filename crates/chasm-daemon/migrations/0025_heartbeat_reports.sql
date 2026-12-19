-- A wake-up an agent armed for itself in a turn it owes reports on
-- (`crate::report`): `armed_in` is that turn, as `<session>:<run>.<n>` of
-- its first turn ID, and `reports` the prompts it owes reports on, JSON of
-- `[[action, sender], ...]`. The turn its wake starts owes them in turn.
ALTER TABLE schedules ADD COLUMN armed_in TEXT;
ALTER TABLE schedules ADD COLUMN reports TEXT;
CREATE INDEX schedules_armed_in ON schedules (armed_in) WHERE armed_in IS NOT NULL;
