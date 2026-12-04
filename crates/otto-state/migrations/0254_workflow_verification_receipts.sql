CREATE TABLE workflow_verification_receipts (
    run_id TEXT NOT NULL REFERENCES workflow_runs(id) ON DELETE CASCADE,
    node_id TEXT NOT NULL,
    wait_id TEXT NOT NULL,
    entry_json TEXT NOT NULL,
    PRIMARY KEY (run_id, node_id, wait_id)
) WITHOUT ROWID;
