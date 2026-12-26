-- Remote work: run a command on another Mac that runs Otto
-- (docs/features/remote-work.md), and the phone's Cloudflare tunnel
-- (docs/features/phone-access.md). New tables only.

-- This Mac as a worker. One row; no row = off.
CREATE TABLE remote_work_host (
    id          INTEGER PRIMARY KEY CHECK (id = 1),
    enabled     INTEGER NOT NULL DEFAULT 0,
    max_jobs    INTEGER NOT NULL DEFAULT 1,
    cpu_limit   INTEGER NOT NULL DEFAULT 0,
    updated_at  TEXT NOT NULL
);

-- Computers asking this Mac to run work. The commitment and the nonce make the
-- code both screens show; only the hash of the poll secret is kept.
CREATE TABLE remote_work_pairings (
    id                TEXT PRIMARY KEY,
    client_name       TEXT NOT NULL,
    peer_ip           TEXT NOT NULL,
    commitment        TEXT NOT NULL,
    nonce             TEXT NOT NULL,
    code              TEXT,
    poll_secret_hash  TEXT,
    status            TEXT NOT NULL DEFAULT 'started'
                      CHECK (status IN ('started','waiting','approved','denied','consumed','expired')),
    created_at        TEXT NOT NULL,
    expires_at        TEXT NOT NULL
);

-- Computers allowed to run work here. The token is a credential of its own
-- kind: it is accepted by /remote-work/worker only.
CREATE TABLE remote_work_clients (
    id            TEXT PRIMARY KEY,
    name          TEXT NOT NULL,
    token_hash    TEXT NOT NULL UNIQUE,
    created_at    TEXT NOT NULL,
    last_seen_at  TEXT NOT NULL,
    last_ip       TEXT
);

-- What those computers ran here. The id is chosen by the sender, so a repeated
-- request is the same job, never a second one.
CREATE TABLE remote_work_jobs (
    id            TEXT PRIMARY KEY,
    client_id     TEXT NOT NULL,
    repo_key      TEXT NOT NULL,
    repo_name     TEXT NOT NULL,
    subdir        TEXT NOT NULL DEFAULT '',
    commit_id     TEXT NOT NULL,
    command       TEXT NOT NULL,
    results_json  TEXT NOT NULL DEFAULT '[]',
    state         TEXT NOT NULL,
    exit_code     INTEGER,
    error         TEXT,
    pid           INTEGER,
    output_bytes  INTEGER NOT NULL DEFAULT 0,
    created_at    TEXT NOT NULL,
    started_at    TEXT,
    finished_at   TEXT
);
CREATE INDEX idx_remote_work_jobs_state ON remote_work_jobs(state, created_at);

-- Computers this Mac may send work to. The token is in the Keychain
-- (token_ref); the two pins are SHA-256 of the certificate and of its key.
CREATE TABLE remote_work_computers (
    id            TEXT PRIMARY KEY,
    name          TEXT NOT NULL,
    address       TEXT NOT NULL,
    cert_pin      TEXT NOT NULL,
    key_pin       TEXT NOT NULL,
    token_ref     TEXT NOT NULL,
    created_by    TEXT NOT NULL,
    created_at    TEXT NOT NULL,
    last_seen_at  TEXT
);

-- What this Mac sent to the others.
CREATE TABLE remote_work_runs (
    id              TEXT PRIMARY KEY,
    user_id         TEXT NOT NULL,
    by_agent        INTEGER NOT NULL DEFAULT 0,
    computer_id     TEXT,
    computer_name   TEXT NOT NULL DEFAULT '',
    folder          TEXT NOT NULL,
    repo_name       TEXT NOT NULL DEFAULT '',
    command         TEXT NOT NULL,
    results_json    TEXT NOT NULL DEFAULT '[]',
    state           TEXT NOT NULL,
    submitted       INTEGER NOT NULL DEFAULT 0,
    exit_code       INTEGER,
    error           TEXT,
    sent_files      INTEGER NOT NULL DEFAULT 0,
    sent_bytes      INTEGER NOT NULL DEFAULT 0,
    transfer_bytes  INTEGER NOT NULL DEFAULT 0,
    output_bytes    INTEGER NOT NULL DEFAULT 0,
    files_json      TEXT NOT NULL DEFAULT '[]',
    created_at      TEXT NOT NULL,
    started_at      TEXT,
    finished_at     TEXT
);
CREATE INDEX idx_remote_work_runs_created ON remote_work_runs(created_at);

-- The opt-in Cloudflare tunnel for phones. One row; no row = off. The tunnel
-- token is in the Keychain.
CREATE TABLE phone_tunnel (
    id          INTEGER PRIMARY KEY CHECK (id = 1),
    enabled     INTEGER NOT NULL DEFAULT 0,
    hostname    TEXT NOT NULL DEFAULT '',
    updated_at  TEXT NOT NULL
);
