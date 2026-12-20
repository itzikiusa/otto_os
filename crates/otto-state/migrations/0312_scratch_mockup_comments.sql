-- Private review notes follow the same user's Scratches across workspaces.
-- An older build can continue to open the original, unmodified files.
CREATE TABLE scratch_mockup_comments (
    id         TEXT PRIMARY KEY NOT NULL,
    owner_id   TEXT NOT NULL,
    path       TEXT NOT NULL,
    entry      TEXT NOT NULL DEFAULT '',
    body       TEXT NOT NULL,
    fragment   TEXT NOT NULL DEFAULT '',
    pin_json   TEXT,
    created_at TEXT NOT NULL,
    resolved   INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX scratch_mockup_comments_page
    ON scratch_mockup_comments(owner_id, path, created_at, id);
