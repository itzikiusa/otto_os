-- A report keeps immutable occurrence keys. Decisions survive report retention.
CREATE TABLE ide_security_review_keys (
    scan_id TEXT NOT NULL REFERENCES ide_security_scans(id) ON DELETE CASCADE,
    fingerprint TEXT NOT NULL,
    review_key TEXT NOT NULL,
    PRIMARY KEY (scan_id, fingerprint)
);
CREATE TABLE ide_security_decisions (
    project_id TEXT NOT NULL REFERENCES ide_named_projects(id) ON DELETE CASCADE,
    review_key TEXT NOT NULL,
    decision TEXT NOT NULL,
    PRIMARY KEY (project_id, review_key)
);
