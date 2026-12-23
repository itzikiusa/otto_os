-- The step a Thread Flow agent worked for, and what its conversation began
-- with (fresh, a session that went on, a copy of one): for the run's token
-- totals per step and role.
-- Nullable additions only: the previous build ignores them.
ALTER TABLE thread_flow_agents ADD COLUMN step_id TEXT;
ALTER TABLE thread_flow_agents ADD COLUMN began TEXT;
