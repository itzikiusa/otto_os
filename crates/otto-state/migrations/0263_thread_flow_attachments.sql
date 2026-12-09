-- A Thread Flow's request attachments (security-review-flow.md e.i): the
-- images and PDFs the person attached, as [{name, mime, bytes, sha256, path}]
-- (the files live with the run's evidence). Additive: an older daemon
-- ignores the column and its inserts take the default.
ALTER TABLE thread_flow_runs ADD COLUMN attachments_json TEXT NOT NULL DEFAULT '[]';
