-- A Security Review run's triage outcome on each flow finding
-- (security-review-flow.md §d): verdict confirmed | questionable | dismissed
-- (NULL for every other flow), and meta_json with the security severity,
-- CWE/CVE, target, request ids, engine and the engine's fingerprint.
-- Additive: an older daemon ignores both columns and its inserts take the
-- defaults.
ALTER TABLE thread_flow_findings ADD COLUMN verdict TEXT
    CHECK (verdict IS NULL OR verdict IN ('confirmed', 'questionable', 'dismissed'));
ALTER TABLE thread_flow_findings ADD COLUMN meta_json TEXT NOT NULL DEFAULT '{}';
