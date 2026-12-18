-- Iteration 3 hot-query & boot-recovery indexes eliminating verified SQLite
-- full-table SCANs and TEMP B-TREE sorts across session_usage_links, sessions,
-- database_changes, database_change_attempts, api_automation_runs,
-- broker_replays, skill_evals, mcp_approvals, design_links, media_audio_jobs,
-- media_tts_clips, and gha_pins.
--
-- Strictly rollback-safe (`set_ignore_missing(true)` / `migration_compat` clean):
-- - Adds indexes only; no tables or columns are dropped, renamed, or altered.
-- - None of the duplicate indexes dropped in 0300_perf_indexes.sql are touched.

-- P3-ADV-01: Covering index for usage-tailer attribution (`list_usage_attribution`).
CREATE INDEX IF NOT EXISTS idx_session_usage_links_attr
    ON session_usage_links (provider_session_id, session_id, workspace_id, provider)
    WHERE provider_session_id > '';

-- P3-ADV-01: Periodic channel auto-archive/prune cleanup queries.
CREATE INDEX IF NOT EXISTS idx_sessions_channel_cleanup
    ON sessions (archived, last_active_at)
    WHERE kind = 'agent' AND source = 'channel';

-- P3-ADV-01: Boot recovery partial indexes.
CREATE INDEX IF NOT EXISTS idx_database_changes_active
    ON database_changes (status)
    WHERE status IN ('running', 'outcome_unknown');

CREATE INDEX IF NOT EXISTS idx_database_change_attempts_active
    ON database_change_attempts (state)
    WHERE state IN ('running', 'queued');

CREATE INDEX IF NOT EXISTS idx_api_automation_runs_running
    ON api_automation_runs (status)
    WHERE status = 'running';

CREATE INDEX IF NOT EXISTS idx_broker_replays_running
    ON broker_replays (status, created_at)
    WHERE status = 'running';

CREATE INDEX IF NOT EXISTS idx_skill_evals_running
    ON skill_evals (status)
    WHERE status = 'running';

-- P3-RC-03: Pending MCP approvals lookup by session_id (`watch_mcp`).
CREATE INDEX IF NOT EXISTS idx_mcp_approvals_pending_session
    ON mcp_approvals (requested_by_session_id, created_at)
    WHERE status = 'pending';

-- P3-RI-06: Design links, media audio/TTS jobs, and GHA pins.
CREATE INDEX IF NOT EXISTS idx_design_links_src_dst_created
    ON design_links (src_artifact_id, dst_kind, dst_id, created_at);

CREATE INDEX IF NOT EXISTS idx_design_links_src_rel_created
    ON design_links (src_artifact_id, rel, created_at);

CREATE INDEX IF NOT EXISTS idx_design_links_dst_rel_created
    ON design_links (dst_kind, dst_id, rel, created_at);

CREATE INDEX IF NOT EXISTS idx_media_audio_jobs_ws_created_id
    ON media_audio_jobs (workspace_id, created_at DESC, id DESC);

CREATE INDEX IF NOT EXISTS idx_media_tts_clips_ws_created_id
    ON media_tts_clips (workspace_id, created_at DESC, id DESC);

CREATE INDEX IF NOT EXISTS idx_gha_pins_connection
    ON gha_pins (connection_id);
