-- v0.8.4 Iteration 1 hot-query & boot-recovery indexes eliminating verified
-- SQLite full-table SCANs and TEMP B-TREE sorts across phone_devices,
-- skill_reviews, goal_loops, mcp_call_log, mcp_approvals, mcp_policies,
-- design_artifacts, design_signals, product_learnings, agent_rooms,
-- agent_runtime_sessions, connections, repos, canvas_scenes,
-- ide_named_projects, media_tts_providers, and connection_sections.
--
-- Strictly rollback-safe (`set_ignore_missing(true)` / `migration_compat` clean):
-- - Adds `CREATE INDEX IF NOT EXISTS` statements only.
-- - No tables or columns are dropped, renamed, or altered.

-- 1. phone_devices: periodic expiry sweeps (`expires_at < ? OR idle_expires_at < ?`
--    via MULTI-INDEX OR) and covering recent-device lookup (`recently_used`).
CREATE INDEX IF NOT EXISTS idx_phone_devices_expiry
    ON phone_devices (expires_at, idle_expires_at, last_seen_at);

CREATE INDEX IF NOT EXISTS idx_phone_devices_idle_expiry
    ON phone_devices (idle_expires_at);

CREATE INDEX IF NOT EXISTS idx_phone_devices_recent
    ON phone_devices (last_seen_at, expires_at, idle_expires_at, name);

-- 2. skill_reviews: partial boot-recovery index for active reviews.
CREATE INDEX IF NOT EXISTS idx_skill_reviews_running
    ON skill_reviews (status)
    WHERE status = 'running';

-- 3. goal_loops: boot-recovery (`status = 'running' OR (status = 'paused' AND
--    run_started_at IS NOT NULL)` via MULTI-INDEX OR) and workspace list ordering.
CREATE INDEX IF NOT EXISTS idx_goal_loops_status_run_started
    ON goal_loops (status, run_started_at);

CREATE INDEX IF NOT EXISTS idx_goal_loops_ws_created
    ON goal_loops (workspace_id, created_at DESC);

-- 4. mcp_call_log: covering partial index for `stats()` per-tool aggregates and
--    composite index for decision-filtered call log listings.
CREATE INDEX IF NOT EXISTS idx_mcp_call_log_stats_executed
    ON mcp_call_log (server_id, tool, ok, latency_ms, bytes, created_at, server_name)
    WHERE decision != 'denied'
      AND decision != 'pending_approval'
      AND decision != 'dry_run'
      AND dry_run = 0;

CREATE INDEX IF NOT EXISTS idx_mcp_call_log_decision_created
    ON mcp_call_log (decision, created_at DESC);

-- 5. mcp_approvals: covering index for `count_by_server_tool` GROUP BY and
--    keyset-paging order index for unfiltered `list()`.
CREATE INDEX IF NOT EXISTS idx_mcp_approvals_server_tool
    ON mcp_approvals (server_id, tool, status, workspace_id, expires_at);

CREATE INDEX IF NOT EXISTS idx_mcp_approvals_created_id
    ON mcp_approvals (created_at DESC, id DESC);

-- 6. mcp_policies: priority + created_at ordering without TEMP B-TREE.
CREATE INDEX IF NOT EXISTS idx_mcp_policies_priority_created
    ON mcp_policies (priority, created_at);

-- 7. design_artifacts: covering created_at ordering (`all_ids`) and partial
--    source_kind index (`source_index`).
CREATE INDEX IF NOT EXISTS idx_design_artifacts_created
    ON design_artifacts (created_at, id);

CREATE INDEX IF NOT EXISTS idx_design_artifacts_source_kind
    ON design_artifacts (source_kind)
    WHERE source_kind IS NOT NULL;

-- 8. design_signals: global created_at DESC listing and version GC lookup.
CREATE INDEX IF NOT EXISTS idx_design_signals_created
    ON design_signals (created_at DESC);

CREATE INDEX IF NOT EXISTS idx_design_signals_version
    ON design_signals (version_id)
    WHERE version_id IS NOT NULL;

-- 9. product_learnings: unconditional created_at DESC ordering (`active_only = false`).
CREATE INDEX IF NOT EXISTS idx_product_learnings_created
    ON product_learnings (created_at DESC);

-- 10. agent_rooms: covering retention scan (`message_count > ?`) and workspace
--     list ordering (`created_at ASC`).
CREATE INDEX IF NOT EXISTS idx_agent_rooms_msg_count
    ON agent_rooms (message_count, id);

CREATE INDEX IF NOT EXISTS idx_agent_rooms_ws_created
    ON agent_rooms (workspace_id, created_at ASC);

-- 11. agent_runtime_sessions: global and per-owner recency ordering.
CREATE INDEX IF NOT EXISTS idx_agent_runtime_sessions_last_active
    ON agent_runtime_sessions (last_active_at DESC);

CREATE INDEX IF NOT EXISTS idx_agent_runtime_sessions_owner_active
    ON agent_runtime_sessions (created_by, last_active_at DESC);

-- 12. connections: global list ordering (`ORDER BY name, id LIMIT ?`) and
--     section cleanup (`WHERE section_id = ?`).
CREATE INDEX IF NOT EXISTS idx_connections_name_id
    ON connections (name, id);

CREATE INDEX IF NOT EXISTS idx_connections_section
    ON connections (section_id)
    WHERE section_id IS NOT NULL;

-- 13. repos: global and per-workspace name ordering.
CREATE INDEX IF NOT EXISTS idx_repos_name
    ON repos (name);

CREATE INDEX IF NOT EXISTS idx_repos_ws_name
    ON repos (workspace_id, name);

-- 14. canvas_scenes: covering import scan (`SELECT id, updated_at ORDER BY created_at`).
CREATE INDEX IF NOT EXISTS idx_canvas_scenes_created
    ON canvas_scenes (created_at, id, updated_at);

-- 15. ide_named_projects: pinned + recency ordering and root/name lookup.
CREATE INDEX IF NOT EXISTS idx_ide_named_projects_pinned_updated
    ON ide_named_projects (pinned DESC, updated_at DESC);

CREATE INDEX IF NOT EXISTS idx_ide_named_projects_root_name
    ON ide_named_projects (primary_root, name, owner_user_id);

-- 16. media_tts_providers: list ordering (`builtin DESC, created_at ASC, id ASC`).
CREATE INDEX IF NOT EXISTS idx_media_tts_providers_order
    ON media_tts_providers (builtin DESC, created_at ASC, id ASC);

-- 17. connection_sections: global and workspace+scope ordering (`position, name`).
CREATE INDEX IF NOT EXISTS idx_connection_sections_pos_name
    ON connection_sections (position, name);

CREATE INDEX IF NOT EXISTS idx_connection_sections_ws_scope_pos
    ON connection_sections (workspace_id, scope, position, name);
