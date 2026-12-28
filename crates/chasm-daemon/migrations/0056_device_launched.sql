-- The app that was launched last on the device and how, as JSON, to launch
-- it so again; NULL if none was.
ALTER TABLE devices ADD COLUMN launched TEXT;
