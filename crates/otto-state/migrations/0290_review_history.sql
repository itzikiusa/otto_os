-- Review evidence belongs to the project, even if an old report ages out.
-- A legacy decision without a known author or timestamp stays unattributed.
CREATE TABLE ide_security_review_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    project_id TEXT NOT NULL REFERENCES ide_named_projects(id) ON DELETE CASCADE,
    review_key TEXT NOT NULL,
    scope TEXT NOT NULL CHECK (scope IN ('occurrence','report','project')),
    actor_id TEXT,
    scan_id TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    previous TEXT,
    decision TEXT NOT NULL,
    expires_at TEXT,
    expired INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX ide_security_review_timeline ON ide_security_review_events(project_id,review_key,id DESC);

-- The live decision table is untouched so a previous binary can still read it.
CREATE TABLE ide_security_review_deadlines (
    project_id TEXT NOT NULL,
    review_key TEXT NOT NULL,
    event_id INTEGER NOT NULL REFERENCES ide_security_review_events(id) ON DELETE CASCADE,
    due_ms INTEGER NOT NULL,
    PRIMARY KEY (project_id,review_key),
    FOREIGN KEY (project_id,review_key) REFERENCES ide_security_decisions(project_id,review_key) ON DELETE CASCADE
);
CREATE INDEX ide_security_review_due ON ide_security_review_deadlines(project_id,due_ms);
