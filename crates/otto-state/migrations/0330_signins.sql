-- Sign-ins: Otto signs in to a service behind an access gate (Cloudflare
-- Access and an identity provider) with a site credential; the person answers
-- the second factor. No secret is stored here: the password stays the site
-- credential's Keychain item, the session cookies are the Keychain item
-- `signin-jar-<id>`. New tables only.
CREATE TABLE signins (
    id               TEXT PRIMARY KEY,
    user_id          TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name             TEXT NOT NULL,
    url              TEXT NOT NULL,             -- https start page of the service
    credential_id    TEXT REFERENCES browser_credentials(id) ON DELETE SET NULL,
    hosts_json       TEXT NOT NULL,             -- the exact hosts that may get the password
    provider         TEXT,                      -- name of the sign-in choice to press
    -- Only resting states: a run in progress lives in memory.
    state            TEXT NOT NULL DEFAULT 'signed_out'
                     CHECK (state IN ('signed_out', 'needs_you', 'signed_in', 'failed')),
    reason           TEXT,
    last_success_at  TEXT,
    expires_at       TEXT,
    created_at       TEXT NOT NULL,
    updated_at       TEXT NOT NULL
);
CREATE INDEX idx_signins_user ON signins(user_id, name);

-- A password Otto typed that no page has accepted yet. It is written before the
-- password goes out and removed once the page moves on, so a refusal, a cancel or
-- a crash all leave it: the same password is not typed again by itself, by any
-- sign-in of that credential.
CREATE TABLE signin_password_marks (
    credential_id  TEXT PRIMARY KEY REFERENCES browser_credentials(id) ON DELETE CASCADE,
    -- Which password: its Keychain reference and the user name, never the
    -- password. A changed one has another reference.
    secret_ref     TEXT NOT NULL,
    created_at     TEXT NOT NULL
);

-- Which connection uses which sign-in. A consumer uses at most one.
CREATE TABLE signin_bindings (
    consumer_kind  TEXT NOT NULL,               -- jenkins | argocd | k8s | api_env
    consumer_id    TEXT NOT NULL,
    signin_id      TEXT NOT NULL REFERENCES signins(id) ON DELETE CASCADE,
    options_json   TEXT NOT NULL DEFAULT '{}',
    created_at     TEXT NOT NULL,
    PRIMARY KEY (consumer_kind, consumer_id)
);
CREATE INDEX idx_signin_bindings_signin ON signin_bindings(signin_id);
