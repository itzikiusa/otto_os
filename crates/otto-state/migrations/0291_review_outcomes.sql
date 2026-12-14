-- Keep decisions readable by builds that know only open, linked and dismissed.
-- The optional refinement is tied to one event, never to a file or line number.
ALTER TABLE ide_security_review_events ADD COLUMN outcome TEXT;
CREATE INDEX ide_security_review_outcomes
    ON ide_security_review_events(project_id,review_key,id DESC) WHERE outcome IS NOT NULL;
CREATE INDEX ide_security_review_key_lookup ON ide_security_review_keys(scan_id,review_key);
