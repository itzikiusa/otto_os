CREATE INDEX idx_wf_runs_chat_conversation
    ON workflow_runs(
        CASE WHEN json_valid(input_json) THEN json_extract(input_json, '$.channel') END,
        CASE WHEN json_valid(input_json) THEN json_extract(input_json, '$.chat') END,
        CASE WHEN json_valid(input_json) THEN json_extract(input_json, '$.thread') END,
        started_at DESC, id DESC
    )
    WHERE json_valid(input_json)
      AND (CASE WHEN json_valid(input_json) THEN json_extract(input_json, '$.channel') END) IS NOT NULL;

CREATE INDEX idx_workflow_checkpoints_missing_summary
    ON workflow_checkpoints(run_id) WHERE summary_json IS NULL;

CREATE INDEX idx_workflow_checkpoints_summary_status
    ON workflow_checkpoints(run_id,
        CASE WHEN json_valid(summary_json) THEN json_extract(summary_json, '$.status') END);


CREATE INDEX idx_workflow_runs_retention_age
    ON workflow_runs(started_at, workflow_id);
