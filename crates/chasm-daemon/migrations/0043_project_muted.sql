-- The user muted the project: nothing from it raises a banner or a sound.
ALTER TABLE projects ADD COLUMN muted INTEGER NOT NULL DEFAULT 0;
