-- Claims survive in-place retries and checkpoint resets. Loop child IDs include
-- the iteration and step index. Only the first claimant may call create_pr.
CREATE TABLE workflow_pr_operations (
    run_id TEXT NOT NULL REFERENCES workflow_runs(id) ON DELETE CASCADE,
    node_id TEXT NOT NULL,
    repo_id TEXT NOT NULL,
    operation_id TEXT NOT NULL UNIQUE,
    source TEXT NOT NULL,
    target TEXT NOT NULL,
    head_sha TEXT NOT NULL,
    receipt TEXT,
    PRIMARY KEY (run_id, node_id, repo_id)
);
