-- Feature: CI/CD page — pins, build facts, history and search (design
-- otto-ci-redesign §6 "Pins", §7, §10). Conventions: TEXT ULID ids, RFC3339
-- TEXT timestamps, INTEGER booleans. Additive only: an older build ignores
-- the new tables and the new nullable column.

-- The regex a controller's build versions are read with; NULL = the default
-- (`otto_jenkins::facts::DEFAULT_VERSION_PATTERN`).
ALTER TABLE jenkins_controllers ADD COLUMN version_pattern TEXT;

-- A person's pinned jobs, per controller: they follow the person to another
-- window and the phone.
CREATE TABLE IF NOT EXISTS jenkins_pins (
    user_id       TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    controller_id TEXT NOT NULL REFERENCES jenkins_controllers(id) ON DELETE CASCADE,
    job           TEXT NOT NULL,
    created_at    TEXT NOT NULL,
    PRIMARY KEY (user_id, controller_id, job)
);

-- Build facts read from Jenkins' job API. A finished build never changes, so
-- its row is written once; a running one is re-read until it finishes.
-- `parameters` is a JSON array of {name, value?, secret} (values redacted);
-- `stages` a JSON array of {name, status, duration_ms}, NULL until asked.
CREATE TABLE IF NOT EXISTS jenkins_build_facts (
    controller_id TEXT NOT NULL REFERENCES jenkins_controllers(id) ON DELETE CASCADE,
    job           TEXT NOT NULL,
    number        INTEGER NOT NULL,
    result        TEXT,
    building      INTEGER NOT NULL DEFAULT 0,
    timestamp     INTEGER NOT NULL DEFAULT 0,
    duration_ms   INTEGER NOT NULL DEFAULT 0,
    display_name  TEXT NOT NULL DEFAULT '',
    description   TEXT,
    version       TEXT,
    branch        TEXT,
    commit_sha    TEXT,
    parameters    TEXT NOT NULL DEFAULT '[]',
    started_by    TEXT,
    stages        TEXT,
    fetched_at    TEXT NOT NULL,
    PRIMARY KEY (controller_id, job, number)
);
CREATE INDEX IF NOT EXISTS idx_jenkins_build_facts_time
    ON jenkins_build_facts(controller_id, timestamp DESC);

-- Per job: when it was last refreshed (the 15 s throttle) and whether the
-- cache already reaches Jenkins' oldest kept build.
CREATE TABLE IF NOT EXISTS jenkins_job_facts (
    controller_id  TEXT NOT NULL REFERENCES jenkins_controllers(id) ON DELETE CASCADE,
    job            TEXT NOT NULL,
    refreshed_at   TEXT,
    oldest_reached INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (controller_id, job)
);
