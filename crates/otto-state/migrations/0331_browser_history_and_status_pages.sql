-- Browser: the addresses a person opened (address suggestions, History), and
-- the pages pinned to Home's Status box. New tables only.

-- One row per person, workspace and address; a repeat visit moves it up.
-- Private tabs and local files are never written here, and the address is
-- cleaned first (otto-browser src/pages: no fragment, no user:password@, no
-- query that carries a one-time code or a token).
CREATE TABLE browser_history (
    id              TEXT PRIMARY KEY,
    workspace_id    TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    user_id         TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    url             TEXT NOT NULL,
    title           TEXT NOT NULL DEFAULT '',
    visits          INTEGER NOT NULL DEFAULT 1,
    last_visited_at TEXT NOT NULL,
    UNIQUE (workspace_id, user_id, url)
);
CREATE INDEX idx_browser_history_ws_user_last
    ON browser_history(workspace_id, user_id, last_visited_at);

-- target is an absolute path (kind 'file') or an http(s) address (kind 'url').
-- session_id is the agent session that published it; NULL for a person. The
-- name is kept beside it so the page still says who made it after the session
-- is gone.
CREATE TABLE status_pages (
    id             TEXT PRIMARY KEY,
    workspace_id   TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    title          TEXT NOT NULL,
    kind           TEXT NOT NULL CHECK (kind IN ('file', 'url')),
    target         TEXT NOT NULL,
    session_id     TEXT,
    publisher_name TEXT NOT NULL DEFAULT '',
    created_by     TEXT NOT NULL,
    created_at     TEXT NOT NULL,
    updated_at     TEXT NOT NULL,
    UNIQUE (workspace_id, kind, target)
);
CREATE INDEX idx_status_pages_ws_created ON status_pages(workspace_id, created_at);
