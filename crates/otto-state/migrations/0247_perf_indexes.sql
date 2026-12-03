-- Performance indexes & denormalized turn-outcome columns.
-- Strictly additive and rollback-safe: only nullable ADD COLUMN statements
-- and CREATE INDEX IF NOT EXISTS statements (a rolled-back binary ignores
-- both and continues inserting/reading cleanly).

-- 1. Agent runtime sessions & entities
ALTER TABLE agent_runtime_sessions ADD COLUMN last_turn_status TEXT;
ALTER TABLE agent_runtime_sessions ADD COLUMN last_error_class TEXT;

CREATE INDEX IF NOT EXISTS idx_agent_runtime_sessions_user_active
    ON agent_runtime_sessions(last_active_at DESC)
    WHERE meta IS NULL
       OR NOT json_valid(meta)
       OR json_extract(meta, '$.source') IS NULL
       OR json_extract(meta, '$.source') NOT IN ('workflow', 'review', 'review_summarizer');

CREATE INDEX IF NOT EXISTS idx_agent_runtime_sessions_ws_active
    ON agent_runtime_sessions(workspace_id, last_active_at DESC);

CREATE INDEX IF NOT EXISTS idx_agent_runtime_entities_seq_cov
    ON agent_runtime_entities(session_id, kind, sequence DESC, entity_id);

-- Backfill denormalized last_turn_status for pre-migration sessions.
UPDATE agent_runtime_sessions
SET last_turn_status = (
    SELECT CASE json_extract(t.payload_json, '$.status')
        WHEN 'completed' THEN 'completed'
        WHEN 'failed' THEN 'failed'
        WHEN 'interrupted' THEN 'interrupted'
        WHEN 'cancelled' THEN 'interrupted'
        ELSE NULL
    END
    FROM agent_runtime_entities t
    WHERE t.session_id = agent_runtime_sessions.id
      AND t.kind = 'turn'
    ORDER BY t.sequence DESC
    LIMIT 1
)
WHERE last_turn_status IS NULL
  AND EXISTS (
      SELECT 1 FROM agent_runtime_entities t
      WHERE t.session_id = agent_runtime_sessions.id
        AND t.kind = 'turn'
  );

-- 2. Memories
CREATE INDEX IF NOT EXISTS idx_memories_ws_active_updated
    ON memories(workspace_id, active, updated_at DESC);

-- 3. Product stories & children
CREATE INDEX IF NOT EXISTS idx_product_testcases_story
    ON product_testcases(story_id);

CREATE INDEX IF NOT EXISTS idx_product_story_versions_story_kind_ver
    ON product_story_versions(story_id, kind, version_no DESC);

CREATE INDEX IF NOT EXISTS idx_product_revision_summaries_story_kind_ver
    ON product_revision_summaries(story_id, kind, version_no DESC);

CREATE INDEX IF NOT EXISTS idx_product_transcripts_story_created_id
    ON product_transcripts(story_id, created_at DESC, id DESC);

CREATE INDEX IF NOT EXISTS idx_product_mockup_annotations_story
    ON product_mockup_annotations(story_id);

-- 4. Code reviews
CREATE INDEX IF NOT EXISTS idx_review_agent_prompts_created
    ON review_agent_prompts(created_at, review_id);

CREATE INDEX IF NOT EXISTS idx_review_diffs_created
    ON review_diffs(created_at, review_id);

CREATE INDEX IF NOT EXISTS idx_review_findings_first_seen
    ON review_findings(first_seen_review_id);

-- 5. Design Hall
CREATE INDEX IF NOT EXISTS idx_design_artifacts_head
    ON design_artifacts(head_version_id)
    WHERE head_version_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_design_artifacts_approved
    ON design_artifacts(approved_version_id)
    WHERE approved_version_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_design_artifacts_project_status
    ON design_artifacts(project_id, status, updated_at DESC);

CREATE INDEX IF NOT EXISTS idx_design_links_src_version
    ON design_links(src_version_id)
    WHERE src_version_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_design_links_pinned_version
    ON design_links(pinned_version_id)
    WHERE pinned_version_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_design_signals_version
    ON design_signals(version_id)
    WHERE version_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_design_publishes_version
    ON design_publishes(version_id);

CREATE INDEX IF NOT EXISTS idx_design_versions_kind_created
    ON design_versions(kind, created_at);

-- 6. Vault ghost-link resolution
CREATE INDEX IF NOT EXISTS idx_vault_links_ghost_key
    ON vault_links(vault_id, lower(trim(raw_target)), src_path)
    WHERE dst_path IS NULL;

-- 7. Workflows
CREATE INDEX IF NOT EXISTS idx_wf_checkpoints_review_id
    ON workflow_checkpoints(
        CASE WHEN json_valid(checkpoint_json) THEN json_extract(checkpoint_json, '$.output.review_id') END
    )
    WHERE json_valid(checkpoint_json)
      AND json_extract(checkpoint_json, '$.output.review_id') IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_wf_runs_chat_thread
    ON workflow_runs(
        CASE WHEN json_valid(input_json) THEN json_extract(input_json, '$.channel') END,
        CASE WHEN json_valid(input_json) THEN json_extract(input_json, '$.chat') END,
        CASE WHEN json_valid(input_json) THEN json_extract(input_json, '$.thread') END,
        started_at DESC
    )
    WHERE json_valid(input_json)
      AND json_extract(input_json, '$.thread') IS NOT NULL;
