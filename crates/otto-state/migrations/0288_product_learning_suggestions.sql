-- A paused human rule and a suggestion awaiting review are different states.
-- Older rows carry no reliable origin. Leave their attribution unknown.
ALTER TABLE product_learnings ADD COLUMN suggestion_state TEXT;
