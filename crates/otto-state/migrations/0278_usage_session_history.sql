-- No transcript, cwd or credentials. Titles may be generated from a message.
-- The Usage setting controls retaining and displaying these labels.
-- The workspace and user remain the lifetime and visibility boundaries.
CREATE TABLE usage_session_history (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    provider TEXT NOT NULL,
    provider_session_id TEXT,
    provider_slug TEXT,
    account_id TEXT,
    last_active_at TEXT,
    title TEXT NOT NULL,
    created_by TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    created_at TEXT NOT NULL,
    kind TEXT NOT NULL,
    source TEXT,
    recorded_at INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE INDEX usage_history_workspace ON usage_session_history(workspace_id);
CREATE INDEX usage_history_owner ON usage_session_history(created_by);

CREATE INDEX usage_history_age ON usage_session_history(recorded_at);

CREATE INDEX usage_history_titles_age ON usage_session_history(recorded_at) WHERE title <> '';

CREATE VIEW usage_history_policy AS
SELECT COALESCE(json_extract(config, '$.enabled'), 1) AS enabled,
       COALESCE(json_extract(config, '$.retain_session_titles'), 1) AS titles,
       MIN(3650, MAX(1, COALESCE(json_extract(config, '$.retention_days'), 180))) AS days
FROM (SELECT (SELECT value_json FROM settings WHERE key='usage' AND json_valid(value_json)) AS config);

-- Indexed age sweep on new history writes, including headless Git drafts.
CREATE TRIGGER usage_history_expire AFTER INSERT ON usage_session_history
BEGIN
    -- Titles follow raw-event retention, ownership must survive as long as
    -- the daily token rollup or a non-root caller would lose their own totals.
    DELETE FROM usage_session_history WHERE recorded_at < unixepoch() - 86400 * (SELECT MAX(180, days) FROM usage_history_policy);
    UPDATE usage_session_history SET title = '' WHERE title <> '' AND recorded_at < unixepoch() - 86400 * (SELECT days FROM usage_history_policy);
END;

CREATE TRIGGER usage_history_sessions
AFTER DELETE ON sessions
WHEN OLD.kind = 'agent' AND EXISTS (SELECT 1 FROM workspaces WHERE id = OLD.workspace_id)
 AND EXISTS (SELECT 1 FROM users WHERE id = OLD.created_by)
 AND (SELECT enabled FROM usage_history_policy)
BEGIN
    INSERT OR REPLACE INTO usage_session_history
        (id, workspace_id, provider, provider_session_id, title, created_by, created_at, kind, source, last_active_at, provider_slug, account_id)
    VALUES (OLD.id, OLD.workspace_id, OLD.provider, OLD.provider_session_id,
            CASE WHEN (SELECT titles FROM usage_history_policy) THEN OLD.title ELSE '' END,
            OLD.created_by, OLD.created_at, OLD.kind,
            CASE WHEN json_valid(OLD.meta_json) THEN
                CASE WHEN json_type(OLD.meta_json, '$.source') = 'text'
                     THEN json_extract(OLD.meta_json, '$.source')
                     WHEN json_extract(OLD.meta_json, '$.usage_surface') = 'ide' THEN 'ide' END
            END, OLD.last_active_at,
            CASE WHEN json_valid(OLD.meta_json) THEN
                CASE WHEN json_type(OLD.meta_json, '$.provider_slug') = 'text' THEN json_extract(OLD.meta_json, '$.provider_slug') END END,
            CASE WHEN json_valid(OLD.meta_json) THEN
                CASE WHEN json_type(OLD.meta_json, '$.account_id') = 'text' THEN json_extract(OLD.meta_json, '$.account_id') END END);
END;

CREATE TRIGGER usage_history_agent_runtime_sessions
AFTER DELETE ON agent_runtime_sessions
WHEN EXISTS (SELECT 1 FROM workspaces WHERE id = OLD.workspace_id)
 AND EXISTS (SELECT 1 FROM users WHERE id = OLD.created_by)
 AND (SELECT enabled FROM usage_history_policy)
BEGIN
    INSERT OR REPLACE INTO usage_session_history
        (id, workspace_id, provider, provider_session_id, title, created_by, created_at, kind, source, last_active_at, provider_slug, account_id)
    VALUES (OLD.id, OLD.workspace_id, OLD.provider, OLD.native_thread_id,
            CASE WHEN (SELECT titles FROM usage_history_policy) THEN OLD.title ELSE '' END,
            OLD.created_by, OLD.created_at, 'thread',
            CASE WHEN json_valid(OLD.meta) THEN
                CASE WHEN json_type(OLD.meta, '$.source') = 'text'
                     THEN json_extract(OLD.meta, '$.source')
                     WHEN json_extract(OLD.meta, '$.usage_surface') = 'ide' THEN 'ide' END
            END, OLD.last_active_at,
            CASE WHEN json_valid(OLD.meta) THEN
                CASE WHEN json_type(OLD.meta, '$.provider_slug') = 'text' THEN json_extract(OLD.meta, '$.provider_slug') END END,
            CASE WHEN json_valid(OLD.meta) THEN
                CASE WHEN json_type(OLD.meta, '$.account_id') = 'text' THEN json_extract(OLD.meta, '$.account_id') END END);
END;
