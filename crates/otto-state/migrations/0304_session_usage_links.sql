-- Durable mapping from child/nested provider conversation/rollout IDs
-- (e.g. `codex exec` review workers spawned from an Otto Claude session, or
-- child `agy`/`claude` invocations inside any Otto session) back to the
-- initiating Otto session and workspace. Purely additive (rollback-safe).
CREATE TABLE IF NOT EXISTS session_usage_links (
    provider_family     TEXT NOT NULL,
    provider_session_id TEXT NOT NULL,
    session_id          TEXT NOT NULL,
    workspace_id        TEXT NOT NULL,
    provider            TEXT NOT NULL,
    created_at          INTEGER NOT NULL DEFAULT (unixepoch()),
    PRIMARY KEY (provider_family, provider_session_id)
);

CREATE INDEX IF NOT EXISTS idx_session_usage_links_session
    ON session_usage_links(session_id);
