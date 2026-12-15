-- Product stories/analyses, PR reviews, and Media 3D job lookup indexes (I4-4 / I4-5).
--
-- Strictly rollback-safe (`set_ignore_missing(true)` / `migration_compat` clean):
-- - Adds indexes only; no tables or columns are dropped, renamed, or altered.
-- - Standard SQLite B-tree and partial indexes maintained transparently by
--   older binaries.

-- 1. Product stories newest-first listing without temp B-tree sort.
CREATE INDEX IF NOT EXISTS idx_product_stories_created
    ON product_stories(created_at DESC);

-- 2. Partial index for watched product stories ordered newest-first.
CREATE INDEX IF NOT EXISTS idx_product_stories_watching
    ON product_stories(watch_enabled, created_at DESC)
    WHERE watch_enabled = 1;

-- 3. Partial index for boot reaper `list_running_analyses` (`WHERE status = 'running'`).
CREATE INDEX IF NOT EXISTS idx_product_analyses_running
    ON product_analyses(status)
    WHERE status = 'running';

-- 4. Partial index for boot reaper `fail_running` / `list_running` (`WHERE status = 'running'`).
CREATE INDEX IF NOT EXISTS idx_pr_reviews_running
    ON pr_reviews(status)
    WHERE status = 'running';

-- 5. Partial index for boot reaper `fail_orphaned_agents`: avoids scanning all
--    historical `pr_reviews` rows and running `json_each(agents_json)` on startup.
CREATE INDEX IF NOT EXISTS idx_pr_reviews_live_agents
    ON pr_reviews(id)
    WHERE status != 'running'
      AND (instr(agents_json, '"pending"') > 0
        OR instr(agents_json, '"running"') > 0
        OR instr(agents_json, '"waiting"') > 0);

-- 6. Ordered (repo_id, pr_number, created_at DESC) lookup for `latest_id_for_pr`,
--    `latest_for_pr`, `list_for_pr`, and `find_prior_done_for_pr` without temp B-tree sort.
CREATE INDEX IF NOT EXISTS idx_pr_reviews_repo_pr_created
    ON pr_reviews(repo_id, pr_number, created_at DESC);

-- 7. Media 3D jobs workspace-scoped & global ordered listings without temp B-tree sort.
CREATE INDEX IF NOT EXISTS idx_media_3d_jobs_ws_created
    ON media_3d_jobs(workspace_id, created_at DESC, id DESC);

CREATE INDEX IF NOT EXISTS idx_media_3d_jobs_created
    ON media_3d_jobs(created_at DESC, id DESC);
