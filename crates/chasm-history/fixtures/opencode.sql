-- Minimal projection from OpenCode 2.x. split assistant parts can be
-- followed by inline blocks from a writer that stores them in the envelope.
CREATE TABLE session_v2(id TEXT PRIMARY KEY, parent_id TEXT, directory TEXT, title TEXT, time_updated INTEGER);
CREATE TABLE session_message(id TEXT PRIMARY KEY, session_id TEXT, type TEXT, seq INTEGER, time_created INTEGER, data TEXT);
CREATE TABLE session_part(session_id TEXT, message_id TEXT, ordinal INTEGER, data TEXT);
CREATE TABLE event_sequence(aggregate_id TEXT PRIMARY KEY, seq INTEGER);
INSERT INTO event_sequence VALUES ('ses_main', 42);
INSERT INTO session_v2 VALUES
 ('ses_main', NULL, '/code/worktrees/blue', 'Pick a color', 50),
 ('ses_child', 'ses_main', '/code/worktrees/blue', 'Child', 45),
 ('ses_empty', NULL, '/code/worktrees/red', 'Probe', 55);
INSERT INTO session_message VALUES
 ('a','ses_main','assistant',2,19,'{"content":[{"type":"text","text":"Started."}]}'),
 ('u','ses_main','user',1,20,'{"text":"Show colors"}'),
 ('c','ses_child','user',1,25,'{"text":"childonly"}'),
 ('s','ses_main','synthetic',3,30,'{"text":"wakeonly","metadata":{"source":"shell"}}'),
 ('b','ses_main','assistant',4,40,'{"content":[{"type":"tool","name":"read","state":{"status":"pending","input":{"filePath":"queuedonly"}}}]}');
INSERT INTO session_part VALUES
 ('ses_main','a',2,'{"type":"tool","name":"shell","id":"call1","state":{"status":"completed","metadata":{"status":"running","shellID":"sh_123"},"input":{"command":"echo blue"},"content":[{"type":"text","text":"outputonly"}]}}'),
 ('ses_main','a',1,'{"type":"reasoning","text":"thoughtonly"}'),
 ('ses_main','b',1,'{"type":"text","text":"Finished."}'),
 ('ses_main','b',2,'malformed'),
 ('ses_main','b',3,'{"type":"tool","name":"read","state":{"status":"error","input":{"filePath":"missing"},"error":{"message":"File unavailable"}}}'),
 ('ses_main','b',4,'{"type":"tool","name":"read","state":{"status":"running","input":{"filePath":"runningonly"}}}');
