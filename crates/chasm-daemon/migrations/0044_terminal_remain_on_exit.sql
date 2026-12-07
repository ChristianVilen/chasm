-- A terminal whose pane stays after its process exits by itself, showing
-- how it ended, as it was created to. Other terminals close then, unless
-- the config's terminal.remain_on_exit keeps them.
ALTER TABLE terminals ADD COLUMN remain_on_exit INTEGER NOT NULL DEFAULT 0;
