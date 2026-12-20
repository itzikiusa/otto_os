-- Keep run steering separate from the original request and agent replies.
ALTER TABLE thread_flow_runs ADD COLUMN directions_json TEXT NOT NULL DEFAULT '[]';
