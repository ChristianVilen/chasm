-- A shell terminal that runs one command a configured popup asked for, over
-- the window and in no layout. Its row is of kind 'shell' otherwise, so
-- nothing that lists popups or shells adopts it.
ALTER TABLE terminals ADD COLUMN one_shot INTEGER NOT NULL DEFAULT 0;
