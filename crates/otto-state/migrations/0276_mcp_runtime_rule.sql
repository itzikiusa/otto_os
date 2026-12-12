-- Structured Threads have no PTY session row. Keep the old FK and add a
-- second one so each session rule disappears with its actual owner. An
-- older build sees a NULL session_id and cannot apply a thread's rule.
ALTER TABLE mcp_auto_approve_rules ADD COLUMN runtime_session_id TEXT
    REFERENCES agent_runtime_sessions(id) ON DELETE CASCADE;
DROP INDEX idx_mcp_auto_approve_unique_args;
CREATE UNIQUE INDEX idx_mcp_auto_approve_unique_args ON mcp_auto_approve_rules(
    scope, IFNULL(workspace_id, ''), COALESCE(session_id, runtime_session_id, ''),
    target_kind, target, IFNULL(args_match, '')
);
