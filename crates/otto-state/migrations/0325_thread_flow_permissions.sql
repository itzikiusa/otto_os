-- What a Thread Flow's agents asked permission for while it ran, who decided
-- it (an AI, a fixed rule or a person), the answer and why.
-- A nullable addition only: the previous build ignores it.
ALTER TABLE thread_flow_runs ADD COLUMN permissions_json TEXT;
