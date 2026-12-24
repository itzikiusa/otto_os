-- Scripts of the API client that are programs (Python, Shell, Go, Java, Rust):
-- which ones a person wrote or approved. code_hash is the SHA-256 of the
-- language and the exact text; a changed script is another one. A new table only.
CREATE TABLE api_script_approvals (
    user_id      TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    code_hash    TEXT NOT NULL,
    lang         TEXT NOT NULL,
    approved_at  TEXT NOT NULL,
    PRIMARY KEY (user_id, code_hash)
);

-- The digest of each compiled script as the compiler left it. The programs lie
-- in the data folder; one that no longer has its digest is compiled again.
CREATE TABLE api_script_programs (
    entry    TEXT PRIMARY KEY,
    digest   TEXT NOT NULL,
    kept_at  TEXT NOT NULL
);
