CREATE TABLE workflow_handoff_receipts (
    run_id TEXT NOT NULL REFERENCES workflow_runs(id) ON DELETE CASCADE,
    node_id TEXT NOT NULL,
    step_file TEXT NOT NULL,
    completed_at TEXT NOT NULL,
    PRIMARY KEY (run_id, node_id)
) WITHOUT ROWID;
