-- Feature: Jenkins console — the controller registry (design
-- jenkins-devops.md §4 "Layer 4"). Conventions: TEXT ULID ids, RFC3339 TEXT
-- timestamps, INTEGER booleans.
--
-- One row = one Jenkins controller Otto talks to over REST. The API token is
-- NOT here: it lives in the Keychain under `secret_ref` (`jenkins-<id>`).
-- `ssh_connection_id` names an Otto SSH connection the requests tunnel
-- through; `allow_private` is the per-controller opt-in for a loopback / LAN
-- address (cloud metadata and the daemon's own port stay refused).
-- `catalog_fingerprint` is the hash of the controller's plugin list the
-- Jenkinsfile step catalogue was last built from.
CREATE TABLE IF NOT EXISTS jenkins_controllers (
    id                  TEXT PRIMARY KEY,
    workspace_id        TEXT REFERENCES workspaces(id) ON DELETE SET NULL,
    name                TEXT NOT NULL,
    url                 TEXT NOT NULL,
    username            TEXT NOT NULL,
    secret_ref          TEXT,
    environment         TEXT NOT NULL DEFAULT 'dev' CHECK (environment IN ('dev', 'staging', 'prod')),
    color               TEXT,
    ssh_connection_id   TEXT REFERENCES connections(id) ON DELETE SET NULL,
    allow_private       INTEGER NOT NULL DEFAULT 0,
    catalog_fingerprint TEXT,
    created_by          TEXT REFERENCES users(id) ON DELETE SET NULL,
    created_at          TEXT NOT NULL,
    updated_at          TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_jenkins_controllers_name ON jenkins_controllers(name);
