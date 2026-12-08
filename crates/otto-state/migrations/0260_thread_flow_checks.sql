-- Thread Flow verification checklist. Additive: older daemons ignore the new
-- table and columns, and their row upserts leave them untouched.

CREATE TABLE IF NOT EXISTS thread_flow_checks (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES thread_flow_runs(id) ON DELETE CASCADE,
    seq INTEGER NOT NULL,
    title TEXT NOT NULL,
    detail TEXT NOT NULL DEFAULT '',
    kind TEXT NOT NULL,
    priority TEXT NOT NULL,
    command TEXT,
    how TEXT NOT NULL DEFAULT '',
    expect TEXT NOT NULL DEFAULT '',
    metric_json TEXT,
    requests_json TEXT NOT NULL DEFAULT '[]',
    method TEXT NOT NULL DEFAULT 'judgment',
    source TEXT NOT NULL DEFAULT 'plan',
    task_ids_json TEXT NOT NULL DEFAULT '[]',
    status TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    rounds_allowed INTEGER NOT NULL DEFAULT 0,
    preexisting INTEGER NOT NULL DEFAULT 0,
    evidence_json TEXT NOT NULL DEFAULT '[]',
    triage_json TEXT,
    decision_json TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS thread_flow_checks_run ON thread_flow_checks (run_id, seq);

ALTER TABLE thread_flow_runs ADD COLUMN goal TEXT;
ALTER TABLE thread_flow_runs ADD COLUMN pull_requests_json TEXT NOT NULL DEFAULT '[]';
ALTER TABLE thread_flow_runs ADD COLUMN review_scores_json TEXT NOT NULL DEFAULT '[]';

ALTER TABLE thread_flow_tasks ADD COLUMN context TEXT NOT NULL DEFAULT '';
ALTER TABLE thread_flow_tasks ADD COLUMN bet_json TEXT;
ALTER TABLE thread_flow_tasks ADD COLUMN group_name TEXT NOT NULL DEFAULT '';
