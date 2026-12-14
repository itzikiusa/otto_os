-- Older clients continue to create tasks with process-group cleanup enabled.
ALTER TABLE scheduled_tasks ADD COLUMN keep_background_jobs INTEGER NOT NULL DEFAULT 0;
