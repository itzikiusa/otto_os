-- A stopped Thread Flow keeps a deterministic result (what was done, what
-- was not, why it stopped, what Resume does), and a blocking question keeps
-- its recommended answer and the time the lead answers it with that.
-- Nullable additions only: the previous build ignores them.
ALTER TABLE thread_flow_runs ADD COLUMN outcome_json TEXT;
ALTER TABLE thread_flow_questions ADD COLUMN recommended TEXT;
ALTER TABLE thread_flow_questions ADD COLUMN auto_answer_at TEXT;
