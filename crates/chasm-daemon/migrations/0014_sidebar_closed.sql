-- A delayed automatic keep cannot relist a closed project unless the
-- project has current managed work again.
ALTER TABLE projects ADD COLUMN sidebar_closed INTEGER NOT NULL DEFAULT 0;
