-- What a Thread Flow agent is doing right now: its newest message, when it
-- last produced anything, and how long it has been quiet. Nullable / defaulted
-- so the previous build keeps writing rows without these columns.
ALTER TABLE thread_flow_agents ADD COLUMN last_message TEXT;
ALTER TABLE thread_flow_agents ADD COLUMN last_activity_at TEXT;
ALTER TABLE thread_flow_agents ADD COLUMN quiet_secs INTEGER NOT NULL DEFAULT 0;
