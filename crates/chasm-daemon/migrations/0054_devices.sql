-- The simulators chasmd made (crate::devices). chasmd deletes no simulator
-- but those these tables name.

-- What devices are cloned from. `sim_name`, unique to each try at making
-- one, is stored before the simulator is made and `udid` once it is, so a
-- crash in between leaves enough to find it.
CREATE TABLE device_bases (
    base_id TEXT PRIMARY KEY NOT NULL,
    model TEXT NOT NULL,
    model_id TEXT NOT NULL,
    system TEXT NOT NULL,
    system_id TEXT NOT NULL,
    -- JSON list of paths of app bundles.
    apps TEXT NOT NULL DEFAULT '[]',
    sim_name TEXT,
    udid TEXT,
    -- Shut down, set up and never booted since; NULL if not.
    prepared_ms INTEGER,
    -- Since when it waits to be prepared for its own sake.
    asked_ms INTEGER,
    -- The boot of the machine in which it was last started; NULL once it
    -- was seen shut down.
    booted_in TEXT,
    used_ms INTEGER NOT NULL,
    problem TEXT
);

-- A worktree has one device, until the worktree goes.
CREATE TABLE devices (
    device_id TEXT PRIMARY KEY NOT NULL,
    project_id TEXT NOT NULL,
    worktree TEXT NOT NULL UNIQUE,
    base_id TEXT NOT NULL,
    model TEXT NOT NULL,
    system TEXT NOT NULL,
    sim_name TEXT,
    udid TEXT,
    booted_in TEXT,
    used_ms INTEGER NOT NULL,
    problem TEXT,
    -- What it was last booted with; NULL if with all services.
    profile TEXT
);

-- The devices worktrees hold or wait for, first come, first served.
CREATE TABLE device_leases (
    device_id TEXT PRIMARY KEY NOT NULL REFERENCES devices(device_id) ON DELETE CASCADE,
    asked_ms INTEGER NOT NULL,
    used_ms INTEGER NOT NULL,
    session_id TEXT,
    -- What the worktree's project asks for (crate::devices::slim): `stock`,
    -- `slim`, or `slim+` and the features kept.
    profile TEXT NOT NULL
);

-- The agent of each device's worktree that waits for the user to hand over
-- control of it (crate::devices::asks).
CREATE TABLE device_asks (
    device_id TEXT PRIMARY KEY NOT NULL,
    session_id TEXT NOT NULL,
    why TEXT NOT NULL,
    asked_ms INTEGER NOT NULL
);

-- Simulators being copied (crate::devices::copies). A copy goes on when the
-- chasmd that asked for it ends, so the next one has to know of it.
CREATE TABLE device_copies (
    -- The name of what is being made.
    sim_name TEXT PRIMARY KEY NOT NULL,
    -- The simulator that is copied.
    source TEXT NOT NULL,
    -- The boot of the machine it began in, which it doesn't outlive.
    boot TEXT NOT NULL
);

-- Simulators to delete, and the directories of devices whose worktree is
-- gone. A row goes once what it names is gone.
CREATE TABLE device_trash (
    trash_id INTEGER PRIMARY KEY,
    sim_name TEXT,
    udid TEXT,
    device_id TEXT,
    since_ms INTEGER NOT NULL
);

-- The physical memory a device took on this machine
-- (crate::devices::memory). Versions of macOS differ in it by gigabytes, so
-- each has rows of its own.
CREATE TABLE device_costs (
    host TEXT NOT NULL,
    system TEXT NOT NULL,
    profile TEXT NOT NULL,
    bytes INTEGER NOT NULL,
    PRIMARY KEY (host, system, profile)
);
