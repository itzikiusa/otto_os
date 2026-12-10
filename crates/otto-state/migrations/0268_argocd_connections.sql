-- Feature: Argo CD (CI/CD page, design §8 / §10). Conventions: TEXT ULID
-- ids, RFC3339 TEXT timestamps, INTEGER booleans.
--
-- One row = one Argo CD server Otto talks to over its REST API. The API token
-- (a local account's long-lived API key) is NOT here: it lives in the
-- Keychain under `secret_ref` (`argocd-<id>`). `allow_private` is the
-- per-connection opt-in for a loopback / LAN address (cloud metadata and the
-- daemon's own port stay refused).
CREATE TABLE IF NOT EXISTS argocd_connections (
    id            TEXT PRIMARY KEY,
    workspace_id  TEXT REFERENCES workspaces(id) ON DELETE SET NULL,
    name          TEXT NOT NULL,
    url           TEXT NOT NULL,
    secret_ref    TEXT,
    environment   TEXT NOT NULL DEFAULT 'dev' CHECK (environment IN ('dev', 'staging', 'prod')),
    color         TEXT,
    allow_private INTEGER NOT NULL DEFAULT 0,
    created_by    TEXT REFERENCES users(id) ON DELETE SET NULL,
    created_at    TEXT NOT NULL,
    updated_at    TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_argocd_connections_name ON argocd_connections(name);

-- Auto-approve narrowing: a per-tool rule may name argument values
-- (JSON object, e.g. {"connection_id": "...", "app": "shop"}); it then covers
-- only a call whose resolved arguments carry each of them. NULL = any call of
-- the tool (every rule before this migration). The uniqueness of a rule now
-- includes it, so several narrowed rules can exist for one tool.
ALTER TABLE mcp_auto_approve_rules ADD COLUMN args_match TEXT;
DROP INDEX IF EXISTS idx_mcp_auto_approve_unique;
CREATE UNIQUE INDEX IF NOT EXISTS idx_mcp_auto_approve_unique_args ON mcp_auto_approve_rules(
    scope, IFNULL(workspace_id, ''), IFNULL(session_id, ''), target_kind, target, IFNULL(args_match, '')
);
