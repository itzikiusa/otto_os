-- Iteration 1 hot-query indexes eliminating verified SQLite full-table SCANs
-- and TEMP B-TREE sorts across audit_log, sessions, agent_runtime_*,
-- api_history, and database_changes.
--
-- Strictly rollback-safe (`set_ignore_missing(true)` / `migration_compat` clean):
-- - Adds indexes only; no tables or columns are dropped, renamed, or altered.
-- - None of the 24 duplicate indexes dropped in 0300_perf_indexes.sql are touched.

-- 1. `audit_log` target-scoped chronological lookup (`WHERE target = ? ORDER BY ts, rowid`).
CREATE INDEX IF NOT EXISTS idx_audit_log_target_ts
    ON audit_log (target, ts);

-- 2. Partial index for working-session existence checks (`WHERE status = 'working'`).
CREATE INDEX IF NOT EXISTS idx_sessions_working
    ON sessions (id)
    WHERE status = 'working';

-- 3. Partial index for open runtime sessions (`WHERE closed = 0`).
CREATE INDEX IF NOT EXISTS idx_agent_runtime_sessions_open
    ON agent_runtime_sessions (id)
    WHERE closed = 0;

-- 4. Ordered replay of `agent_runtime_entities` by `(session_id, sequence)` without TEMP B-TREE.
CREATE INDEX IF NOT EXISTS idx_agent_runtime_entities_session_seq
    ON agent_runtime_entities (session_id, sequence);

-- 5. Workspace API history keyset/offset paging (`ORDER BY executed_at DESC, id DESC`) without TEMP B-TREE.
CREATE INDEX IF NOT EXISTS idx_api_history_ws_exec_id
    ON api_history (workspace_id, executed_at DESC, id DESC);

-- 6. Global newest-first `database_changes` listing (`ORDER BY created_at DESC, id DESC`) without TEMP B-TREE.
CREATE INDEX IF NOT EXISTS idx_database_changes_created_id
    ON database_changes (created_at DESC, id DESC);
