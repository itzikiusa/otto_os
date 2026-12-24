-- What a Thread Flow waited for longer than expected (a check's command, an
-- agent's turn or the command in it), what its lead or a person decided about
-- it and why; and how long the planner expects a check to take, with the reason.
-- Nullable additions only: the previous build ignores them.
ALTER TABLE thread_flow_runs ADD COLUMN waits_json TEXT;
ALTER TABLE thread_flow_checks ADD COLUMN expected_secs INTEGER;
ALTER TABLE thread_flow_checks ADD COLUMN expected_why TEXT;
