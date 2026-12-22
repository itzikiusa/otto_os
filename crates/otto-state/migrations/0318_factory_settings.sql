-- Factory v2: workspace settings, an item's own flow and set-up, and the
-- start queue. Additive only: the previous build ignores all of it.

CREATE TABLE factory_settings (
    workspace_id  TEXT PRIMARY KEY REFERENCES workspaces(id) ON DELETE CASCADE,
    settings_json TEXT NOT NULL,
    updated_at    TEXT NOT NULL,
    updated_by    TEXT NOT NULL
);

-- The flow (thread-flow preset id) picked for the item; NULL = by its kind.
ALTER TABLE factory_items ADD COLUMN flow_id TEXT;
-- The partial flow settings the item itself set (merged last).
ALTER TABLE factory_items ADD COLUMN config_json TEXT;
-- Skills, links, instructions, stored attachments, and who asked.
ALTER TABLE factory_items ADD COLUMN extras_json TEXT;
-- The folder a person picked for an item outside Git (canonical).
ALTER TABLE factory_items ADD COLUMN folder TEXT;
-- 1: starts by itself when a slot is free. Items queued before this build
-- keep 0: they never start on their own.
ALTER TABLE factory_items ADD COLUMN auto_start INTEGER NOT NULL DEFAULT 0;
ALTER TABLE factory_items ADD COLUMN enqueued_at TEXT;
-- The id of the run being started: set by the atomic claim, so an item is
-- started once and a crash halfway is told apart from a start that happened.
ALTER TABLE factory_items ADD COLUMN starting_run_id TEXT;
CREATE INDEX idx_factory_items_queue ON factory_items (workspace_id, state, auto_start, enqueued_at);
