-- Layouts are kept from layouts_since on (ms): a session or terminal made
-- later is placed by the action that makes it. layouts_adopted_at is when
-- chasmd gave those made before their tabs and restored the UI state's
-- selection; NULL until it has. That is done once: a resource left out of
-- every layout afterwards was taken out on purpose.
ALTER TABLE daemon ADD COLUMN layouts_since INTEGER;
ALTER TABLE daemon ADD COLUMN layouts_adopted_at INTEGER;
UPDATE daemon SET layouts_since = CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER);
