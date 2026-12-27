-- Rooms: control another Mac (docs/features/remote-work.md). Safe with the
-- previous build: every new column has a default, and off is the default.

ALTER TABLE remote_work_host ADD COLUMN control_enabled INTEGER NOT NULL DEFAULT 0;
-- The only apps another Mac may see, as a JSON list of bundle ids; NULL = all.
ALTER TABLE remote_work_host ADD COLUMN control_apps TEXT;
ALTER TABLE remote_work_host ADD COLUMN control_relock INTEGER NOT NULL DEFAULT 1;
-- A person here pressed Stop: nobody controls this Mac until one allows it.
ALTER TABLE remote_work_host ADD COLUMN control_stopped INTEGER NOT NULL DEFAULT 0;
-- An authentication code over the four columns above, with a key from the
-- Keychain: any program of this person can write to this file.
ALTER TABLE remote_work_host ADD COLUMN control_code TEXT;

-- remote_work_pairings has no rows any more: a request to be let in stays in
-- Otto's memory, where no other program can change it or answer it.

-- A Mac has several addresses, and which one reaches it depends on where both are:
-- the others it told, as a JSON list, and the one that worked last. The pinned key
-- must answer at any of them.
ALTER TABLE remote_work_computers ADD COLUMN addresses TEXT;
ALTER TABLE remote_work_computers ADD COLUMN last_address TEXT;

-- Computers allowed to control this Mac. One that may do only this has a row
-- only here: the previous build, which would let every computer of
-- remote_work_clients run commands, then refuses it. A computer with both
-- rights has the same id and token hash in both tables.
CREATE TABLE remote_control_clients (
    id            TEXT PRIMARY KEY,
    name          TEXT NOT NULL,
    token_hash    TEXT NOT NULL UNIQUE,
    created_at    TEXT NOT NULL,
    last_seen_at  TEXT NOT NULL,
    last_ip       TEXT,
    -- The same over id, name and token_hash.
    code          TEXT
);

-- The same over a computer that may run commands, with a key of its own: only a
-- row as the pairing wrote it can get the right to control. NULL = paired by an
-- older build: it runs commands as before, and is paired again for control.
ALTER TABLE remote_work_clients ADD COLUMN code TEXT;

-- "Remove" pressed in the previous build deletes the row it knows. The right to
-- control must not survive that. The code that only takes the right to run
-- commands writes the other row again, in the same transaction.
CREATE TRIGGER remote_work_clients_removed AFTER DELETE ON remote_work_clients
BEGIN
    DELETE FROM remote_control_clients WHERE id = OLD.id;
END;
