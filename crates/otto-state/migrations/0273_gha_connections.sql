-- Feature: CI/CD page — GitHub Actions provider (crates/otto-gha; design
-- otto-ci-redesign §3–§7, §10). Conventions: TEXT ULID ids, RFC3339 TEXT
-- timestamps. Additive only: an older build ignores the new tables.

-- A person's GitHub Actions connections: one of their own git accounts
-- (git_accounts; its token stays in the Keychain) plus the repositories to
-- show. No foreign key on the account: removing it leaves the connection
-- (the page says so) instead of losing the repository list.
CREATE TABLE IF NOT EXISTS gha_connections (
    id           TEXT PRIMARY KEY,
    user_id      TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    account_id   TEXT NOT NULL,
    name         TEXT NOT NULL,
    -- JSON array of "owner/name".
    repos        TEXT NOT NULL DEFAULT '[]',
    prod_pattern TEXT NOT NULL DEFAULT 'prod',
    created_at   TEXT NOT NULL,
    updated_at   TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_gha_connections_user ON gha_connections(user_id);

-- A person's pinned workflows, per connection.
CREATE TABLE IF NOT EXISTS gha_pins (
    user_id       TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    connection_id TEXT NOT NULL REFERENCES gha_connections(id) ON DELETE CASCADE,
    repo          TEXT NOT NULL,
    workflow_id   INTEGER NOT NULL,
    created_at    TEXT NOT NULL,
    PRIMARY KEY (user_id, connection_id, repo, workflow_id)
);
