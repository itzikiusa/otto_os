-- v0.8.4 Iteration 2 hot-query & ordering indexes eliminating verified SQLite
-- full-table SCANs and TEMP B-TREE sorts across agent_tasks, mcp_auto_approve_rules,
-- provider_accounts, provider_models, workspace_integrations, plugins, users,
-- k8s_monitor_configs, k8s_clusters, ide_local_sdks, personal_agent_delegations,
-- personal_agents, personal_agent_schedules, scheduled_tasks, improvement_edits,
-- review_findings, pr_review_comments, pr_reviews, vault_docs_runs, browser_tabs,
-- browser_annotations, db_saved_queries, eval_golden_tasks, eval_matrices,
-- product_attachments, product_mockup_annotations, repo_rules, skill_evals,
-- git_accounts, issue_accounts, database_change_attempts, workflow_triggers,
-- workflows, and broker_lag_alerts.
--
-- Strictly rollback-safe (`set_ignore_missing(true)` / `migration_compat` clean):
-- - Adds `CREATE INDEX IF NOT EXISTS` statements only.
-- - No tables or columns are dropped, renamed, or altered.

-- 1. agent_tasks: pending-nudge sweeps (global & per-session) and ordered task lists.
CREATE INDEX IF NOT EXISTS idx_agent_tasks_nudge_pending_created
    ON agent_tasks (created_at, id)
    WHERE nudge_pending = 1;

CREATE INDEX IF NOT EXISTS idx_agent_tasks_nudge_pending_session
    ON agent_tasks (session_id, created_at, id)
    WHERE nudge_pending = 1;

CREATE INDEX IF NOT EXISTS idx_agent_tasks_session_pos_id
    ON agent_tasks (session_id, position, id);

-- 2. mcp_auto_approve_rules: enabled scope lookup without full-table scan.
CREATE INDEX IF NOT EXISTS idx_mcp_auto_approve_enabled_scope
    ON mcp_auto_approve_rules (scope, workspace_id, created_at, id)
    WHERE enabled = 1;

-- 3. provider_accounts & provider_models: ordered per-user listing and non-manual aggregate.
CREATE INDEX IF NOT EXISTS idx_provider_accounts_user_prov_label
    ON provider_accounts (user_id, provider, label);

CREATE INDEX IF NOT EXISTS idx_provider_models_non_manual
    ON provider_models (provider, fetched_at)
    WHERE source != 'manual';

-- 4. workspace_integrations: enabled-channel boot sweep.
CREATE INDEX IF NOT EXISTS idx_workspace_integrations_enabled
    ON workspace_integrations (workspace_id, channel)
    WHERE enabled = 1;

-- 5. plugins: ordered list and hot bearer-token authentication lookup.
CREATE INDEX IF NOT EXISTS idx_plugins_name
    ON plugins (name);

CREATE INDEX IF NOT EXISTS idx_plugins_token_enabled
    ON plugins (token)
    WHERE enabled = 1;

-- 6. users: creation-time listing without TEMP B-TREE.
CREATE INDEX IF NOT EXISTS idx_users_created_at
    ON users (created_at);

-- 7. k8s_monitor_configs & k8s_clusters: enabled monitor poll and NOCASE name listing.
CREATE INDEX IF NOT EXISTS idx_k8s_monitor_configs_enabled
    ON k8s_monitor_configs (cluster_id)
    WHERE enabled = 1;

CREATE INDEX IF NOT EXISTS idx_k8s_clusters_name_nocase_id
    ON k8s_clusters (name COLLATE NOCASE, id);

-- 8. ide_local_sdks: host-scoped SDK listing ordered by created_at DESC.
CREATE INDEX IF NOT EXISTS idx_ide_local_sdks_host_created
    ON ide_local_sdks (host_key, created_at DESC);

-- 9. personal_agent_delegations, personal_agents, personal_agent_schedules.
CREATE INDEX IF NOT EXISTS idx_personal_agent_delegations_undelivered
    ON personal_agent_delegations (created_at)
    WHERE delivered_at IS NULL;

CREATE INDEX IF NOT EXISTS idx_personal_agent_delegations_lead_running
    ON personal_agent_delegations (lead_agent_id, created_at DESC)
    WHERE status = 'running';

CREATE INDEX IF NOT EXISTS idx_personal_agents_ws_created
    ON personal_agents (workspace_id, created_at ASC, id ASC);

CREATE INDEX IF NOT EXISTS idx_personal_agent_schedules_agent_created
    ON personal_agent_schedules (agent_id, created_at ASC, id ASC);

-- 10. scheduled_tasks: workspace listing ordered by created_at DESC.
CREATE INDEX IF NOT EXISTS idx_scheduled_tasks_ws_created
    ON scheduled_tasks (workspace_id, created_at DESC);

-- 11. improvement_edits: run listing, workspace+status listing, pending badge count.
CREATE INDEX IF NOT EXISTS idx_improvement_edits_run_created
    ON improvement_edits (run_id, created_at);

CREATE INDEX IF NOT EXISTS idx_improvement_edits_ws_status_created
    ON improvement_edits (workspace_id, status, created_at DESC);

CREATE INDEX IF NOT EXISTS idx_improvement_edits_pending_ws
    ON improvement_edits (workspace_id)
    WHERE status = 'pending';

-- 12. review_findings, pr_review_comments, pr_reviews.
CREATE INDEX IF NOT EXISTS idx_review_findings_review_sev_path_line
    ON review_findings (review_id, severity DESC, path, line);

CREATE INDEX IF NOT EXISTS idx_review_findings_review_created
    ON review_findings (review_id, created_at);

CREATE INDEX IF NOT EXISTS idx_review_findings_ws_repo_pr_fp
    ON review_findings (workspace_id, repo_id, pr_number, fingerprint, updated_at DESC);

CREATE INDEX IF NOT EXISTS idx_pr_review_comments_review_created
    ON pr_review_comments (review_id, created_at);

CREATE INDEX IF NOT EXISTS idx_pr_review_comments_draft
    ON pr_review_comments (review_id)
    WHERE state = 'draft' AND posted = 0;

CREATE INDEX IF NOT EXISTS idx_pr_reviews_created_desc
    ON pr_reviews (created_at DESC);

-- 13. vault_docs_runs: workspace-scoped history and refine-note latest lookup.
CREATE INDEX IF NOT EXISTS idx_vault_docs_runs_vault_ws_started
    ON vault_docs_runs (vault_id, ws_id, started_at DESC, id DESC);

CREATE INDEX IF NOT EXISTS idx_vault_docs_runs_refine_note
    ON vault_docs_runs (vault_id, note_path, started_at DESC, id DESC)
    WHERE kind = 'refine';

-- 14. browser_tabs & browser_annotations: ordered workspace/URL lists.
CREATE INDEX IF NOT EXISTS idx_browser_tabs_ws_created
    ON browser_tabs (workspace_id, created_at);

CREATE INDEX IF NOT EXISTS idx_browser_annotations_ws_url_created
    ON browser_annotations (workspace_id, url, created_at);

CREATE INDEX IF NOT EXISTS idx_browser_annotations_ws_created
    ON browser_annotations (workspace_id, created_at);

-- 15. db_saved_queries, eval_golden_tasks, eval_matrices, skill_evals.
CREATE INDEX IF NOT EXISTS idx_db_saved_queries_ws_created
    ON db_saved_queries (workspace_id, created_at DESC);

CREATE INDEX IF NOT EXISTS idx_eval_golden_tasks_ws_repo_created
    ON eval_golden_tasks (workspace_id, repo_key, created_at DESC);

CREATE INDEX IF NOT EXISTS idx_eval_golden_tasks_ws_created
    ON eval_golden_tasks (workspace_id, created_at DESC);

CREATE INDEX IF NOT EXISTS idx_eval_matrices_ws_created
    ON eval_matrices (workspace_id, created_at DESC);

CREATE INDEX IF NOT EXISTS idx_skill_evals_matrix_created
    ON skill_evals (matrix_id, created_at);

-- 16. product_attachments & product_mockup_annotations: ordered child lists.
CREATE INDEX IF NOT EXISTS idx_product_attachments_story_created
    ON product_attachments (story_id, created_at ASC);

CREATE INDEX IF NOT EXISTS idx_product_mockup_annotations_att_created
    ON product_mockup_annotations (attachment_id, created_at ASC);

-- 17. repo_rules, git_accounts, issue_accounts.
CREATE INDEX IF NOT EXISTS idx_repo_rules_ws_created
    ON repo_rules (workspace_id, created_at DESC);

CREATE INDEX IF NOT EXISTS idx_repo_rules_ws_enabled_created
    ON repo_rules (workspace_id, enabled, created_at);

CREATE INDEX IF NOT EXISTS idx_git_accounts_user_created
    ON git_accounts (user_id, created_at);

CREATE INDEX IF NOT EXISTS idx_issue_accounts_user_created
    ON issue_accounts (user_id, created_at);

-- 18. database_change_attempts, workflows, broker_lag_alerts.
CREATE INDEX IF NOT EXISTS idx_database_change_attempts_change_ord
    ON database_change_attempts (change_id, ordinal);

CREATE INDEX IF NOT EXISTS idx_workflows_ws_name_nocase
    ON workflows (workspace_id, name COLLATE NOCASE, updated_at DESC);

CREATE INDEX IF NOT EXISTS idx_broker_lag_alerts_cluster_topic_group
    ON broker_lag_alerts (cluster_id, topic, group_name);
