-- Explicit recovery policies reserve their occurrence in the admission transaction.
ALTER TABLE scheduled_task_runs ADD COLUMN occurrence_at TEXT;
-- Each saved report has an independent, ordered delivery ledger. Only the
-- admitted task snapshot knows addresses. A claim blocks concurrent retries.
CREATE TABLE scheduled_deliveries (
    run_id TEXT NOT NULL REFERENCES scheduled_task_runs(id) ON DELETE CASCADE,
    recipient INTEGER NOT NULL,
    state TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    updated_at TEXT NOT NULL,
    digest TEXT NOT NULL,
    PRIMARY KEY(run_id, recipient)
);
CREATE INDEX scheduled_delivery_pending ON scheduled_deliveries(state, updated_at);
