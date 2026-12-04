-- Pending proposals and one-step undo are daemon-owned.
CREATE TABLE personal_agent_instruction_review (
    agent_id TEXT PRIMARY KEY REFERENCES personal_agents(id) ON DELETE CASCADE,
    proposal_json TEXT,
    previous_instructions TEXT,
    applied_instructions TEXT
);

CREATE INDEX idx_scheduled_tasks_enabled_deadline ON scheduled_tasks (enabled, next_run_at);
CREATE INDEX idx_personal_agent_runs_running ON personal_agent_runs (agent_id, started_at DESC)
    WHERE status = 'running';
CREATE INDEX idx_scheduled_task_runs_running ON scheduled_task_runs (task_id)
    WHERE status = 'running';
CREATE INDEX idx_agent_room_members_agent ON agent_room_members (agent_id, room_id);

CREATE TRIGGER personal_agent_schedule_delivery_generation
AFTER UPDATE OF delivery_json ON personal_agent_schedules
WHEN OLD.delivery_json IS NOT NEW.delivery_json
BEGIN
    UPDATE personal_agent_schedules SET admission_generation = admission_generation + 1
        WHERE id = NEW.id;
END;

CREATE INDEX idx_personal_agent_delegations_running_lead
    ON personal_agent_delegations (lead_agent_id, created_at DESC) WHERE status = 'running';

DROP TRIGGER personal_agent_schedule_generation;
CREATE TRIGGER personal_agent_schedule_generation
AFTER UPDATE OF schedule_json, timezone, armed_at, enabled ON personal_agent_schedules
WHEN OLD.schedule_json IS NOT NEW.schedule_json
  OR OLD.timezone IS NOT NEW.timezone
  OR OLD.armed_at IS NOT NEW.armed_at
  OR OLD.enabled IS NOT NEW.enabled
BEGIN
    UPDATE personal_agent_schedules
    SET schedule_generation = schedule_generation + CASE
          WHEN OLD.schedule_json IS NOT NEW.schedule_json OR OLD.timezone IS NOT NEW.timezone
            OR (OLD.armed_at IS NOT NEW.armed_at AND json_extract(NEW.schedule_json, '$.cadence') IS NOT 'once')
          THEN 1 ELSE 0 END,
        admission_generation = admission_generation + 1
    WHERE id = NEW.id;
END;

-- Older preview refreshes could stamp a display-only time. Let the first scan
-- derive eligibility from the durable arm and run cursors.
UPDATE personal_agent_schedules SET next_run_at = NULL;
CREATE INDEX idx_personal_agent_schedules_deadline ON personal_agent_schedules (enabled, next_run_at);
CREATE INDEX idx_personal_agent_autonomy_proactive
    ON personal_agent_autonomy (agent_id)
    WHERE json_valid(config_json) AND json_extract(config_json, '$.proactive.enabled') = 1;

ALTER TABLE personal_agents ADD COLUMN chat_reset_at TEXT;
ALTER TABLE personal_agent_delegations ADD COLUMN outcome_text TEXT;
