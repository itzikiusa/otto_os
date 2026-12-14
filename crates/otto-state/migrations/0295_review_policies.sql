-- The collection belongs to this daemon. Its revision must not rewind when
-- deleting a project also deletes that project's most recent pin events.
CREATE TABLE ide_review_policy_head (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    revision INTEGER NOT NULL CHECK (revision BETWEEN 0 AND 9007199254740991)
);
INSERT INTO ide_review_policy_head VALUES (1, 0);

CREATE TABLE ide_review_policy_versions (
    id INTEGER PRIMARY KEY CHECK (id BETWEEN 1 AND 9007199254740991),
    limits TEXT NOT NULL
);

-- Proposals and default changes are shared. Pin history belongs only to the
-- original project. The current pin is its last pin or unpin event.
CREATE TABLE ide_review_policy_events (
    revision INTEGER PRIMARY KEY,
    action TEXT NOT NULL CHECK (action IN ('propose', 'promote', 'restore', 'pin', 'unpin')),
    version_id INTEGER NOT NULL REFERENCES ide_review_policy_versions(id),
    project_id TEXT REFERENCES ide_named_projects(id) ON DELETE CASCADE,
    actor_id TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    CHECK ((project_id IS NOT NULL) = (action IN ('pin', 'unpin')))
);
CREATE INDEX ide_review_policy_history ON ide_review_policy_events(project_id, revision);
CREATE UNIQUE INDEX ide_review_policy_once ON ide_review_policy_events(action, version_id)
    WHERE action IN ('propose', 'promote');
