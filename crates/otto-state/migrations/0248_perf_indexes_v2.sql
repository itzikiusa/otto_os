-- Performance indexes v2 (v0.7.4 deep perf pass).
-- Strictly additive and rollback-safe: CREATE INDEX IF NOT EXISTS only.
-- Every expression index on a JSON column wraps json_extract(...) in
-- CASE WHEN json_valid(col) THEN ... END and filters WHERE json_valid(col)
-- so rows with malformed JSON never fail INSERT/UPDATE.
--
-- Note: idx_wf_checkpoints_review_id on workflow_checkpoints(output.review_id)
-- was already created in 0247_perf_indexes.sql; workflows.rs is updated to
-- match its exact expression and partial-index predicate.

-- 1. Agent runtime retention sweep (`AgentRuntimeRepo::retained_due`)
CREATE INDEX IF NOT EXISTS idx_agent_runtime_sessions_retain_due
    ON agent_runtime_sessions(
        CASE WHEN json_valid(meta) THEN json_extract(meta, '$.retain_until') END
    )
    WHERE closed = 1
      AND json_valid(meta)
      AND json_extract(meta, '$.retain_until') IS NOT NULL;

-- 2. Audit log filtered time-ordered scans
CREATE INDEX IF NOT EXISTS idx_audit_log_action_ts
    ON audit_log(action, ts DESC, id DESC);

CREATE INDEX IF NOT EXISTS idx_audit_log_user_ts
    ON audit_log(user_id, ts DESC, id DESC);

-- 3. Auth sessions kind + expiry lookups and sweeps
CREATE INDEX IF NOT EXISTS idx_auth_sessions_kind_expires
    ON auth_sessions(kind, expires_at);

-- 4. Resource access enforced-mode fast lookup
CREATE INDEX IF NOT EXISTS idx_resource_access_enforced
    ON resource_access_policies(resource_kind, resource_id)
    WHERE mode = 'enforced';

-- 5. Workspaces active/archived ordered listing
CREATE INDEX IF NOT EXISTS idx_workspaces_archived_created
    ON workspaces(archived, created_at);

-- 6. Workflow runs ordered by (workflow_id, started_at DESC, id DESC)
CREATE INDEX IF NOT EXISTS idx_workflow_runs_wf_started_id
    ON workflow_runs(workflow_id, started_at DESC, id DESC);
