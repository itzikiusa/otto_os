-- A rationale or review note belongs to a single decision. Old entries
-- and callers that omit notes remain unchanged.
ALTER TABLE ide_review_policy_events ADD COLUMN note TEXT;
