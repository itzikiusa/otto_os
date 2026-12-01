ALTER TABLE ide_security_scans ADD COLUMN scanned_roots TEXT NOT NULL DEFAULT '[]';
ALTER TABLE ide_security_scans ADD COLUMN truncated INTEGER NOT NULL DEFAULT 0;
