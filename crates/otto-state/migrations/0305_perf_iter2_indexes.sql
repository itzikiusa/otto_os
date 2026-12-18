-- Iteration 2 hot-query indexes eliminating verified SQLite full-table SCANs
-- and TEMP B-TREE sorts across sessions, media_3d_jobs, media_audio_jobs,
-- media_productions, goal_loops, product_analysis_agents, and product_learnings.
--
-- Strictly rollback-safe (`set_ignore_missing(true)` / `migration_compat` clean):
-- - Adds indexes only; no tables or columns are dropped, renamed, or altered.
-- - None of the duplicate indexes dropped in 0300_perf_indexes.sql are touched.
-- - Does NOT add a duplicate index on `database_change_attempts` (already covered
--   by `UNIQUE(change_id, ordinal)`).

-- P2-RI-04: Admin sessions overview keyset paging (`ORDER BY created_at DESC, id DESC`).
CREATE INDEX IF NOT EXISTS idx_sessions_unarch_created_id
    ON sessions (created_at DESC, id DESC)
    WHERE archived = 0;

CREATE INDEX IF NOT EXISTS idx_sessions_created_id
    ON sessions (created_at DESC, id DESC);

-- P2-RI-06: Media 3D / audio / production artifact lookups and boot recovery scans.
CREATE INDEX IF NOT EXISTS idx_media_3d_jobs_target_artifact
    ON media_3d_jobs (target_artifact_id)
    WHERE target_artifact_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_media_3d_jobs_source_artifact
    ON media_3d_jobs (source_artifact_id)
    WHERE source_artifact_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_media_3d_jobs_active
    ON media_3d_jobs (status)
    WHERE status IN ('queued', 'running');

CREATE INDEX IF NOT EXISTS idx_media_audio_jobs_active
    ON media_audio_jobs (status)
    WHERE status IN ('queued', 'running');

CREATE INDEX IF NOT EXISTS idx_media_productions_active
    ON media_productions (status)
    WHERE status IN ('planning', 'running');

-- P2-RC-14: Partial indexes for active goal loops, analysis agents, and learnings.
CREATE INDEX IF NOT EXISTS idx_goal_loops_active
    ON goal_loops (status)
    WHERE status IN ('running', 'paused', 'blocked');

CREATE INDEX IF NOT EXISTS idx_product_analysis_agents_active
    ON product_analysis_agents (status)
    WHERE status IN ('running', 'waiting');

CREATE INDEX IF NOT EXISTS idx_product_learnings_active_created
    ON product_learnings (created_at DESC)
    WHERE active = 1;
