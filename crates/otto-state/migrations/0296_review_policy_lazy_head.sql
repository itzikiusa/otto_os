-- A full saved-state restore performs plain inserts and considers a seeded
-- singleton a collision. Allocate the counter on the first real change.
-- Retain every used counter, including a prior restore with a stale zero.
DELETE FROM ide_review_policy_head
WHERE singleton = 1 AND revision = 0
  AND NOT EXISTS (SELECT 1 FROM ide_review_policy_versions)
  AND NOT EXISTS (SELECT 1 FROM ide_review_policy_events);
