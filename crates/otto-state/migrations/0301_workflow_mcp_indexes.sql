-- Workflow Runs inbox/last-runs and MCP approval lookup indexes (ID-3).
--
-- Strictly rollback-safe (`set_ignore_missing(true)`):
-- - Adds indexes only; no tables or columns are dropped, renamed, or added.
-- - Standard SQLite B-tree and partial indexes maintained transparently by
--   older binaries.

-- 1. Latest run per workflow (correlated LIMIT 1 in `workflow_last_runs`).
CREATE INDEX IF NOT EXISTS idx_workflow_runs_wf_started_id
    ON workflow_runs(workflow_id, started_at DESC, id DESC);

-- 2. Partial index for currently running workflow runs per workflow.
CREATE INDEX IF NOT EXISTS idx_workflow_runs_wf_running
    ON workflow_runs(workflow_id)
    WHERE status = 'running';

-- 3. Workspace Runs inbox ordering without temp B-tree sort (`workflow_run_search`).
CREATE INDEX IF NOT EXISTS idx_workflow_runs_ws_started_id
    ON workflow_runs(workspace_id, started_at DESC, id DESC);

-- 3b. Extend the partial attention index with `id DESC` so SQLite prefers it
--     over `idx_workflow_runs_ws_started_id` for `ORDER BY started_at DESC, id DESC`
--     without a tie-breaker sort on the Runs inbox "Needs you" filter.
DROP INDEX IF EXISTS idx_workflow_runs_ws_attention;
CREATE INDEX idx_workflow_runs_ws_attention
    ON workflow_runs(workspace_id, started_at DESC, id DESC)
    WHERE status = 'running' OR hold_json IS NOT NULL;

-- 4. Partial indexes for hot MCP approval lookups (`find_usable_in` / `find_pending_in`).
CREATE INDEX IF NOT EXISTS idx_mcp_approvals_usable
    ON mcp_approvals(tool, args_hash, requested_by, decided_at DESC)
    WHERE status = 'approved' AND consumed_at IS NULL;

CREATE INDEX IF NOT EXISTS idx_mcp_approvals_pending
    ON mcp_approvals(tool, args_hash, requested_by, created_at DESC)
    WHERE status = 'pending';
