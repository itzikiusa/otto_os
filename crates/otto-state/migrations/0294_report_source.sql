-- Optional, file-reported identity for comparing stored SARIF documents.
-- Pre-existing exports stay unverified. Old builds omit the column on insert.
ALTER TABLE ide_security_scans ADD COLUMN reported_source TEXT;
