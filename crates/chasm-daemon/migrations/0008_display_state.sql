-- The display preferences the app keeps for the person, not a profile: the
-- text and terminal size offsets. They started in each profile's ui_state
-- blob; the active profile's (else the default's) become the shared ones and
-- the profiles' copies are dropped.
CREATE TABLE display_state (
  id    INTEGER PRIMARY KEY CHECK (id = 1),
  blob  TEXT NOT NULL
);

INSERT INTO display_state (id, blob)
  SELECT 1, json_patch('{}', json_object(
      'text_size_offset', json_extract(blob, '$.text_size_offset'),
      'terminal_size_offset', json_extract(blob, '$.terminal_size_offset')))
  FROM ui_state
  WHERE json_valid(blob) AND json_type(blob) = 'object'
    AND (json_type(blob, '$.text_size_offset') IS NOT NULL
      OR json_type(blob, '$.terminal_size_offset') IS NOT NULL)
  ORDER BY profile_id = COALESCE((SELECT profile_id FROM active_profile), 'default') DESC,
           profile_id = 'default' DESC
  LIMIT 1;

UPDATE ui_state
  SET blob = json_remove(blob, '$.text_size_offset', '$.terminal_size_offset')
  WHERE json_valid(blob) AND json_type(blob) = 'object';
UPDATE ui_state SET bytes = length(CAST(json_quote(blob) AS BLOB));
