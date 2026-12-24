-- Saved parts of the API client: a login, a group of headers or a script kept
-- under a name and used by many requests. A request points at them from its
-- extras (extras.saved, ids only), so the previous build still reads every
-- request. A new table only. A login's secrets live in the Keychain
-- (otto.api.saved.<id>); its row holds markers.
CREATE TABLE api_saved_parts (
    id            TEXT PRIMARY KEY,
    workspace_id  TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    kind          TEXT NOT NULL CHECK (kind IN ('auth', 'headers', 'script')),
    name          TEXT NOT NULL,
    -- {"auth": …} | {"headers": […]} | {"code": "…"}
    data_json     TEXT NOT NULL,
    -- Made or last changed by an agent.
    by_agent      INTEGER NOT NULL DEFAULT 0,
    created_at    TEXT NOT NULL,
    updated_at    TEXT NOT NULL,
    UNIQUE (workspace_id, kind, name)
);
