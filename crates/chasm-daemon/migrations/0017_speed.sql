ALTER TABLE sessions ADD COLUMN speed TEXT;
ALTER TABLE sessions ADD COLUMN speed_action TEXT;
ALTER TABLE sessions ADD COLUMN confirmed_speeds TEXT NOT NULL DEFAULT '[]';
