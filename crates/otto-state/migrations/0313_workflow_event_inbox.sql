-- At most 16 waiting deliveries and 20 recent run references per trigger.
-- No raw bus payloads, credentials, prompts or copies of trigger settings.
CREATE TABLE workflow_event_deliveries (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    trigger_id TEXT NOT NULL REFERENCES workflow_triggers(id) ON DELETE CASCADE,
    generation INTEGER NOT NULL,
    workflow_version INTEGER NOT NULL,
    digest TEXT NOT NULL,
    review_id TEXT,
    repo_id TEXT,
    head_sha TEXT,
    expires_at INTEGER,
    run_id TEXT REFERENCES workflow_runs(id) ON DELETE CASCADE
);
CREATE INDEX workflow_event_by_trigger ON workflow_event_deliveries(trigger_id,seq);
CREATE INDEX workflow_event_by_run ON workflow_event_deliveries(run_id);
CREATE INDEX workflow_event_waiting ON workflow_event_deliveries(seq) WHERE run_id IS NULL;
CREATE INDEX workflow_event_revision ON workflow_event_deliveries(repo_id,head_sha) WHERE head_sha IS NOT NULL;
ALTER TABLE workflow_triggers ADD COLUMN event_overflow INTEGER NOT NULL DEFAULT 0;
ALTER TABLE workflow_triggers ADD COLUMN event_expired INTEGER NOT NULL DEFAULT 0;
ALTER TABLE workflow_triggers ADD COLUMN event_duplicates INTEGER NOT NULL DEFAULT 0;
ALTER TABLE workflow_triggers ADD COLUMN event_overlap TEXT;
