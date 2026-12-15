-- Vault search/link indexes, active workflow_runs index, and strict-prefix
-- duplicate index cleanup.
--
-- Strictly rollback-safe (`set_ignore_missing(true)`):
-- - No tables or columns are dropped, renamed, or added.
-- - Every new index uses standard SQLite built-in deterministic expressions
--   and partial predicates that older binaries maintain transparently.
-- - Every dropped index is a verified non-unique strict-prefix (or exact)
--   duplicate of a retained index or UNIQUE constraint, with zero `INDEXED BY`
--   references (`idx_auth_sessions_scope` and `idx_arm_room_seq` are kept).

-- 1. Drop 24 verified strict-prefix / exact duplicate non-unique indexes
--    (saves ~6.65 MB of B-tree write amplification & page-cache pressure on
--    large vaults, led by idx_vault_links_src + idx_vault_tags_path).
DROP INDEX IF EXISTS idx_vault_links_src;
DROP INDEX IF EXISTS idx_vault_tags_path;
DROP INDEX IF EXISTS idx_audit_log_action;
DROP INDEX IF EXISTS idx_audit_log_user;
DROP INDEX IF EXISTS idx_work_artifacts_item;
DROP INDEX IF EXISTS idx_api_requests_ws;
DROP INDEX IF EXISTS idx_auth_sessions_user;
DROP INDEX IF EXISTS idx_connection_sections_ws;
DROP INDEX IF EXISTS idx_goal_loop_iters;
DROP INDEX IF EXISTS idx_ide_local_sdks_host;
DROP INDEX IF EXISTS idx_mcp_allowlist_ws;
DROP INDEX IF EXISTS idx_mcp_servers_ws;
DROP INDEX IF EXISTS idx_mcp_tools_server;
DROP INDEX IF EXISTS idx_memories_ws;
DROP INDEX IF EXISTS idx_notifications_user;
DROP INDEX IF EXISTS idx_product_versions_story;
DROP INDEX IF EXISTS idx_product_transcripts_story_created_id;
DROP INDEX IF EXISTS idx_product_transcripts_story;
DROP INDEX IF EXISTS idx_provider_accounts_owner;
DROP INDEX IF EXISTS idx_scheduled_tasks_enabled;
DROP INDEX IF EXISTS idx_swarm_runs_task;
DROP INDEX IF EXISTS idx_swarm_tasks_swarm;
DROP INDEX IF EXISTS idx_work_edges_from;
DROP INDEX IF EXISTS idx_workflow_runs_wf;

-- 2. Vault note structured-filter indexes (`type:`, `status:`, `stale:true`).
CREATE INDEX IF NOT EXISTS idx_vault_notes_type
    ON vault_notes(vault_id, okf_type COLLATE NOCASE, path);

CREATE INDEX IF NOT EXISTS idx_vault_notes_fm_status
    ON vault_notes(vault_id, lower(json_extract(frontmatter_json, '$.status')), path)
    WHERE json_extract(frontmatter_json, '$.status') IS NOT NULL
      AND json_extract(frontmatter_json, '$.status') != '';

-- Deterministic superset of `STALE_EXPR` (date('now') cannot appear in a
-- partial index predicate; queries intersect this partial index with the full
-- `STALE_EXPR` check for exact review_at < date('now') parity).
CREATE INDEX IF NOT EXISTS idx_vault_notes_stale_flag
    ON vault_notes(vault_id, path)
    WHERE lower(COALESCE(json_extract(frontmatter_json, '$.status'), '')) = 'stale'
       OR lower(CAST(COALESCE(json_extract(frontmatter_json, '$.stale'), '') AS TEXT)) IN ('1', 'true')
       OR (json_extract(frontmatter_json, '$.review_at') IS NOT NULL
           AND trim(CAST(json_extract(frontmatter_json, '$.review_at') AS TEXT)) != '');

-- 3. Vault link basename expression indexes (`links-to:` exact/stem queries and
--    `links_mentioning` candidate lookup on note creation).
--    `substr(s, length(rtrim(s, replace(s, '/', ''))) + 1)` extracts the exact
--    segment after the last '/' using standard SQLite built-ins.
CREATE INDEX IF NOT EXISTS idx_vault_links_dst_base_lc
    ON vault_links(
        vault_id,
        substr(lower(dst_path), length(rtrim(lower(dst_path), replace(lower(dst_path), '/', ''))) + 1)
    )
    WHERE dst_path IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_vault_links_raw_base_lc
    ON vault_links(
        vault_id,
        substr(
            lower(trim(raw_target)),
            length(rtrim(lower(trim(raw_target)), replace(lower(trim(raw_target)), '/', ''))) + 1
        )
    );

-- 4. Active workflow runs lookup per workflow_id (guards inside BEGIN IMMEDIATE
--    and trigger/scheduled-task concurrency checks).
CREATE INDEX IF NOT EXISTS idx_workflow_runs_wf_active
    ON workflow_runs(workflow_id)
    WHERE status IN ('pending', 'running');
