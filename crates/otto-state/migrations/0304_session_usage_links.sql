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

-- Partial covering indexes for `SessionsRepo::list_usage_attribution()` so
-- `provider_session_id > ''` / `native_thread_id > ''` range-seek instead of
-- scanning all historical sessions and runtime threads.
CREATE INDEX IF NOT EXISTS idx_sessions_usage_attr
    ON sessions(provider_session_id, id, workspace_id, provider)
    WHERE provider_session_id > '';

CREATE INDEX IF NOT EXISTS idx_runtime_sessions_usage_attr
    ON agent_runtime_sessions(native_thread_id, id, workspace_id, provider)
    WHERE native_thread_id > '';

-- Partial index for Storage review cleanup/preview queries filtering by
-- `review_findings(last_seen_review_id)`.
CREATE INDEX IF NOT EXISTS idx_review_findings_last_seen
    ON review_findings(last_seen_review_id)
    WHERE last_seen_review_id IS NOT NULL;
