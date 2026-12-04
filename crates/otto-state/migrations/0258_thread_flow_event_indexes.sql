-- Checkpoint lookup and bounded audit replay use independent index ranges.
CREATE INDEX IF NOT EXISTS thread_flow_events_checkpoint
ON thread_flow_events (run_id, json_extract(payload_json, '$.key'), seq DESC)
WHERE kind = 'checkpoint';

CREATE INDEX IF NOT EXISTS thread_flow_events_recent
ON thread_flow_events (run_id, seq DESC)
WHERE kind <> 'checkpoint';
