-- Assign a saved occurrence without changing its review state. An assignment
-- goes away with the report. Its id is also the optimistic version token.
CREATE TABLE ide_security_review_tasks (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL REFERENCES ide_named_projects(id) ON DELETE CASCADE,
    scan_id TEXT NOT NULL REFERENCES ide_security_scans(id) ON DELETE CASCADE,
    fingerprint TEXT NOT NULL,
    assignee_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    assigned_by TEXT NOT NULL,
    due_ms INTEGER,
    snoozed_ms INTEGER,
    reason TEXT NOT NULL,
    notice_id TEXT,
    UNIQUE(project_id,scan_id,fingerprint)
);
CREATE INDEX ide_security_review_tasks_due ON ide_security_review_tasks(coalesce(snoozed_ms,due_ms))
    WHERE notice_id IS NULL AND due_ms IS NOT NULL;
CREATE INDEX ide_security_review_tasks_scan ON ide_security_review_tasks(scan_id);

-- Only remove the notice owned by this exact assignment, including on
-- report retention or user deletion. Dismissing a notice leaves its receipt.
CREATE TRIGGER ide_security_review_task_cleanup AFTER DELETE ON ide_security_review_tasks
WHEN OLD.notice_id IS NOT NULL
BEGIN
    DELETE FROM notifications WHERE id=OLD.notice_id AND source_key='review-task:'||OLD.id;
END;
