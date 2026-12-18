-- v0.8.4 Iteration 4 write-amplification cleanup & covering/ordering indexes.
--
-- Audit of `0309_v084_iter3_indexes.sql` and all prior migrations:
-- 1. `idx_canvas_scene_versions_scene_id` (0309: `(scene_id)`) is KEPT because
--    SQLite appends implicit `rowid` to secondary indexes, giving `(scene_id, rowid)`
--    order for `WHERE scene_id = ? ORDER BY rowid DESC` (eliminating TEMP B-TREE
--    that `0152`'s `(scene_id, created_at)` cannot satisfy). Both serve distinct
--    queries (`list_versions`/`prune_versions` vs throttle `created_at > ?`).
-- 2. Drops 50 verified redundant indexes (3 exact duplicates + 47 strict left-prefix
--    non-unique indexes superseded by wider composites in 0091/0139/0188/0247/0302/
--    0303/0306/0307/0308/0309/0310), cutting B-tree write amplification across
--    36+ hot tables while preserving every query plan and all rollback invariants.
-- 3. Adds 5 composite ordering indexes for `api_collections`, `api_environments`,
--    `api_automations` (replacing their single-column `workspace_id` indexes),
--    `access_groups`, and `access_roles` — net reduction of 45 B-tree indexes.
--
-- Strictly rollback-safe (`set_ignore_missing(true)` / `migration_compat` clean):
-- - No tables or columns are dropped, renamed, or altered.

-- ============================================================================
-- A. Exact duplicate indexes (byte-for-byte identical definitions)
-- ============================================================================
-- Duplicate of `idx_notifications_user_created_id` (0309: user_id, created_at DESC, id DESC)
DROP INDEX IF EXISTS idx_notifications_user_created;
-- Duplicate of `idx_design_links_pinned` (0160: pinned_version_id WHERE pinned_version_id IS NOT NULL)
DROP INDEX IF EXISTS idx_design_links_pinned_version;
-- Duplicate of `idx_str_running_task` (0174: task_id WHERE status = 'running')
DROP INDEX IF EXISTS idx_scheduled_task_runs_running;

-- ============================================================================
-- B. Strict left-prefix index superseded by UNIQUE partial index (0139)
-- ============================================================================
-- Superseded by `idx_design_artifacts_source` (0139: UNIQUE (source_kind, source_id) WHERE source_kind IS NOT NULL)
DROP INDEX IF EXISTS idx_design_artifacts_source_kind;

-- ============================================================================
-- C. Strict left-prefix indexes superseded by 0307 composites
-- ============================================================================
DROP INDEX IF EXISTS idx_agent_rooms_ws;
DROP INDEX IF EXISTS idx_connection_sections_ws_scope;
DROP INDEX IF EXISTS idx_repos_ws;

-- ============================================================================
-- D. Strict left-prefix indexes superseded by 0308 composites
-- ============================================================================
DROP INDEX IF EXISTS idx_agent_tasks_session;
DROP INDEX IF EXISTS idx_broker_lag_alerts_cluster;
DROP INDEX IF EXISTS idx_browser_ann_ws_url;
DROP INDEX IF EXISTS idx_browser_tabs_ws;
DROP INDEX IF EXISTS idx_db_saved_ws;
DROP INDEX IF EXISTS idx_golden_ws_repo;
DROP INDEX IF EXISTS idx_matrix_ws;
DROP INDEX IF EXISTS idx_git_accounts_user;
DROP INDEX IF EXISTS idx_improvement_edits_run;
DROP INDEX IF EXISTS idx_improvement_edits_ws_status;
DROP INDEX IF EXISTS idx_pr_review_comments_review;
DROP INDEX IF EXISTS idx_mockup_annotations_att;
DROP INDEX IF EXISTS idx_repo_rules_ws;
DROP INDEX IF EXISTS idx_skill_evals_matrix;

-- ============================================================================
-- E. Strict left-prefix indexes superseded by 0309 composites
-- ============================================================================
DROP INDEX IF EXISTS idx_aws_accounts_name;
DROP INDEX IF EXISTS idx_canvas_scenes_story;
DROP INDEX IF EXISTS database_change_events_change;
DROP INDEX IF EXISTS idx_db_dash_ws;
DROP INDEX IF EXISTS idx_db_widget_ws;
DROP INDEX IF EXISTS idx_finding_events_finding;
DROP INDEX IF EXISTS idx_network_profiles_workspace;
DROP INDEX IF EXISTS idx_notifications_created;
DROP INDEX IF EXISTS idx_product_analyses_story;
DROP INDEX IF EXISTS idx_product_events_story;
DROP INDEX IF EXISTS idx_product_notes_story;
DROP INDEX IF EXISTS idx_product_questions_story;
DROP INDEX IF EXISTS idx_product_tcruns_story;
DROP INDEX IF EXISTS idx_product_testcases_run;
DROP INDEX IF EXISTS idx_projects_workspace;
DROP INDEX IF EXISTS idx_workflow_triggers_workflow;

-- ============================================================================
-- F. Strict left-prefix indexes superseded by earlier perf composites
-- ============================================================================
DROP INDEX IF EXISTS idx_agent_runtime_entities_seq;
DROP INDEX IF EXISTS idx_api_history_ws;
DROP INDEX IF EXISTS idx_canvas_scenes_ws;
DROP INDEX IF EXISTS idx_code_symbols_repo;
DROP INDEX IF EXISTS idx_design_links_dst;
DROP INDEX IF EXISTS idx_design_links_src_rel;
DROP INDEX IF EXISTS idx_media_3d_jobs_workspace;
DROP INDEX IF EXISTS idx_media_audio_jobs_workspace;
DROP INDEX IF EXISTS idx_media_tts_clips_workspace;
DROP INDEX IF EXISTS idx_pr_reviews_repo_pr;

-- ============================================================================
-- G. Replace single-column workspace_id indexes with ordered composites + RBAC
-- ============================================================================
DROP INDEX IF EXISTS idx_api_collections_ws;
CREATE INDEX IF NOT EXISTS idx_api_collections_ws_pos_name
    ON api_collections (workspace_id, position, name);

DROP INDEX IF EXISTS idx_api_environments_ws;
CREATE INDEX IF NOT EXISTS idx_api_environments_ws_name_id
    ON api_environments (workspace_id, name, id);

DROP INDEX IF EXISTS idx_api_automations_ws;
CREATE INDEX IF NOT EXISTS idx_api_automations_ws_created_name
    ON api_automations (workspace_id, created_at, name);

CREATE INDEX IF NOT EXISTS idx_access_groups_name_id
    ON access_groups (name, id);

CREATE INDEX IF NOT EXISTS idx_access_roles_kind_name_id
    ON access_roles (resource_kind, name, id);
