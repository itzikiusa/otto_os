-- What a Thread Flow agent's turn used, as its provider reported it: cache
-- writes (and how long they are kept), the model that answered and what the
-- turn cost. The three token columns stay as they are. Nullable, so the
-- previous build keeps writing rows without it.
ALTER TABLE thread_flow_agents ADD COLUMN usage_json TEXT;
