-- The selected editor must accept before the task can use their identity.
ALTER TABLE scheduled_tasks ADD COLUMN pending_owner_id TEXT;
-- Number of consecutive empty scheduled reports in the current bundle.
ALTER TABLE scheduled_task_runs ADD COLUMN heartbeat_count INTEGER NOT NULL DEFAULT 0;
