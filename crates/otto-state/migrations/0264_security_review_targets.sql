-- Security Review targets (docs/design/security-review-flow.md §a, §b).
-- A target is a workspace object: an origin the person confirmed, bound to the
-- addresses it resolved to. Its person-edited settings live in spec_json;
-- confirmation_json is NULL until confirmed (and again after a scope edit or
-- when the host starts resolving elsewhere). Profiles hold only the Keychain
-- reference of their secret, never the secret. No seed rows.
CREATE TABLE security_targets (
    id                TEXT PRIMARY KEY,
    workspace_id      TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    name              TEXT NOT NULL,
    spec_json         TEXT NOT NULL,
    confirmation_json TEXT,
    created_by        TEXT NOT NULL DEFAULT '',
    created_at        TEXT NOT NULL,
    updated_at        TEXT NOT NULL,
    UNIQUE (workspace_id, name)
);

CREATE TABLE security_auth_profiles (
    id              TEXT PRIMARY KEY,
    target_id       TEXT NOT NULL REFERENCES security_targets(id) ON DELETE CASCADE,
    name            TEXT NOT NULL,
    spec_json       TEXT NOT NULL,
    secret_ref      TEXT NOT NULL,
    username_hint   TEXT NOT NULL DEFAULT '',
    last_login_json TEXT,
    created_at      TEXT NOT NULL,
    updated_at      TEXT NOT NULL,
    UNIQUE (target_id, name)
);
