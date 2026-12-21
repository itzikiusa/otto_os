-- Run-local data edits are audit rows, independent of pinned graph versions.
-- The operator revision guards against applying a stale correction twice.
CREATE TABLE workflow_transform_corrections (
    run_id TEXT NOT NULL REFERENCES workflow_runs(id) ON DELETE CASCADE,
    node_id TEXT NOT NULL,
    revision INTEGER NOT NULL,
    actor TEXT NOT NULL,
    corrected_at TEXT NOT NULL,
    patch_json TEXT NOT NULL CHECK (json_valid(patch_json)),
    PRIMARY KEY (run_id, node_id, revision)
);
