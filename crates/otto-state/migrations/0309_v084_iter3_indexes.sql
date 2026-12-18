-- v0.8.4 Iteration 3 hot-query & ordering indexes eliminating EXPLAIN QUERY PLAN-verified
-- SQLite full-table SCANs and TEMP B-TREE sorts across workflow_triggers (Iter-2 audit gap),
-- sessions, canvas_files, canvas_scenes, canvas_scene_versions, git_accounts,
-- issue_accounts, aws_accounts, mcp_profiles, database_change_events, finding_events,
-- governed_imports, network_profiles, db_dashboards, db_widgets, notifications,
-- personal_agent_runs, agent_room_members, product_stories, product_analyses,
-- product_questions, product_notes, product_events, product_testcase_runs,
-- product_testcases, swarm_projects, and workflows.
--
-- Also drops one exact duplicate index identified in the Iteration 2 audit:
--   `idx_personal_agent_delegations_running_lead` (0250) is byte-for-byte identical
--   to `idx_personal_agent_delegations_lead_running` (0308); keeping 0308's index
--   eliminates redundant B-tree write maintenance without breaking rollback safety.
--
-- Strictly rollback-safe (`set_ignore_missing(true)` / `migration_compat` clean):
-- - No tables or columns are dropped, renamed, or altered.

DROP INDEX IF EXISTS idx_personal_agent_delegations_running_lead;

-- 1. workflow_triggers (Iter-2 audit gap): per-workflow listing and hot scheduler tick sweep.
CREATE INDEX IF NOT EXISTS idx_workflow_triggers_wf_created
    ON workflow_triggers (workflow_id, created_at);

CREATE INDEX IF NOT EXISTS idx_workflow_triggers_kind_enabled_created
    ON workflow_triggers (kind, created_at)
    WHERE enabled = 1;

-- 2. sessions: boot-time reconnectable agent sweep (eliminates full-table SCAN) and
--    workspace/creator ordered listings.
CREATE INDEX IF NOT EXISTS idx_sessions_reconnectable_agent
    ON sessions (status, id)
    WHERE kind = 'agent' AND provider_session_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_sessions_ws_created
    ON sessions (workspace_id, created_at);

-- 3. canvas_files (covering size aggregate avoids scanning huge base64 data_url blobs),
--    canvas_scenes (story listing), and canvas_scene_versions (rowid DESC history).
CREATE INDEX IF NOT EXISTS idx_canvas_files_size
    ON canvas_files (size);

CREATE INDEX IF NOT EXISTS idx_canvas_scenes_story_updated
    ON canvas_scenes (story_id, updated_at DESC);

CREATE INDEX IF NOT EXISTS idx_canvas_scene_versions_scene_id
    ON canvas_scene_versions (scene_id);

-- 4. git_accounts, issue_accounts, aws_accounts, mcp_profiles: global ordered listings.
CREATE INDEX IF NOT EXISTS idx_git_accounts_created
    ON git_accounts (created_at);

CREATE INDEX IF NOT EXISTS idx_issue_accounts_created
    ON issue_accounts (created_at);

CREATE INDEX IF NOT EXISTS idx_aws_accounts_name_created
    ON aws_accounts (name, created_at);

CREATE INDEX IF NOT EXISTS idx_mcp_profiles_order
    ON mcp_profiles (locked DESC, builtin DESC, name COLLATE NOCASE, id);

-- 5. database_change_events, finding_events, governed_imports, network_profiles.
CREATE INDEX IF NOT EXISTS idx_database_change_events_change_created_id
    ON database_change_events (change_id, created_at, id);

CREATE INDEX IF NOT EXISTS idx_finding_events_finding_created_id
    ON finding_events (finding_id, created_at, id);

CREATE INDEX IF NOT EXISTS idx_governed_imports_ws_imported
    ON governed_imports (workspace_id, imported_at DESC);

CREATE INDEX IF NOT EXISTS idx_network_profiles_ws_name_id
    ON network_profiles (workspace_id, name, id);

-- 6. db_dashboards & db_widgets: workspace and workspace+creator ordered listings.
CREATE INDEX IF NOT EXISTS idx_db_dashboards_ws_name
    ON db_dashboards (workspace_id, name);

CREATE INDEX IF NOT EXISTS idx_db_dashboards_ws_creator_name
    ON db_dashboards (workspace_id, created_by, name);

CREATE INDEX IF NOT EXISTS idx_db_widgets_ws_created
    ON db_widgets (workspace_id, created_at);

CREATE INDEX IF NOT EXISTS idx_db_widgets_ws_creator_created
    ON db_widgets (workspace_id, created_by, created_at);

-- 7. notifications: tie-breaker id DESC eliminates TEMP B-TREE FOR LAST TERM OF ORDER BY.
CREATE INDEX IF NOT EXISTS idx_notifications_created_id
    ON notifications (created_at DESC, id DESC);

CREATE INDEX IF NOT EXISTS idx_notifications_user_created_id
    ON notifications (user_id, created_at DESC, id DESC);

-- 8. personal_agent_runs & agent_room_members: covering index lookups without TEMP B-TREE.
CREATE INDEX IF NOT EXISTS idx_personal_agent_runs_agent_report_path
    ON personal_agent_runs (agent_id, report_path)
    WHERE report_path IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_agent_room_members_room_created
    ON agent_room_members (room_id, created_at ASC, agent_id);

-- 9. product_* ordered child listings.
CREATE INDEX IF NOT EXISTS idx_product_stories_parent_created
    ON product_stories (parent_id, created_at ASC)
    WHERE parent_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_product_analyses_story_created
    ON product_analyses (story_id, created_at DESC);

CREATE INDEX IF NOT EXISTS idx_product_questions_story_created
    ON product_questions (story_id, created_at);

CREATE INDEX IF NOT EXISTS idx_product_notes_story_created
    ON product_notes (story_id, created_at);

CREATE INDEX IF NOT EXISTS idx_product_events_story_sec_created
    ON product_events (story_id, section, created_at);

CREATE INDEX IF NOT EXISTS idx_product_events_story_created
    ON product_events (story_id, created_at);

CREATE INDEX IF NOT EXISTS idx_product_tcruns_story_created
    ON product_testcase_runs (story_id, created_at DESC);

CREATE INDEX IF NOT EXISTS idx_product_testcases_run_ord_created
    ON product_testcases (run_id, order_idx, created_at);

-- 10. swarm_projects & workflows (goal lookup).
CREATE INDEX IF NOT EXISTS idx_swarm_projects_ws_updated_id
    ON swarm_projects (workspace_id, updated_at DESC, id);

CREATE INDEX IF NOT EXISTS idx_workflows_ws_goal_ref_created
    ON workflows (workspace_id, origin_ref, created_at DESC)
    WHERE origin = 'goal';
