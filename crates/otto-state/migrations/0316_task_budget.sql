-- One durable reservation per billable attempt. A worker can die between
-- admission and publication of its thread id. Never auto-refund that attempt.
CREATE TABLE IF NOT EXISTS task_budget_reservations (
    id               TEXT PRIMARY KEY,
    workspace_id     TEXT NOT NULL,
    task_id          TEXT NOT NULL,
    held_micros      INTEGER NOT NULL CHECK (held_micros > 0),
    paid_micros      INTEGER CHECK (paid_micros >= 0),
    missing_price    INTEGER NOT NULL DEFAULT 0,
    thread_id        TEXT,
    start_ordinal    INTEGER,
    created_at       INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE INDEX IF NOT EXISTS idx_task_budget_total
    ON task_budget_reservations(workspace_id, task_id);
CREATE UNIQUE INDEX IF NOT EXISTS idx_task_budget_turn
    ON task_budget_reservations(workspace_id, task_id, thread_id, start_ordinal)
    WHERE thread_id IS NOT NULL;
