-- Where the device was last set to say it is, as `latitude,longitude` in
-- degrees; NULL if nowhere. The system doesn't tell, and forgets it.
ALTER TABLE devices ADD COLUMN location TEXT;
