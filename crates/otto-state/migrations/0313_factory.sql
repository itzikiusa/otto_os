-- Factory (slice 1): a durable work item a person tracks through
-- spec → plan → build → verify → review → ship. The otto-flows run behind it
-- (`flow_run_id`) is the engine; the item keeps what outlives the run (the
-- request, its gates, its log, accepted findings) and a cache of the derived
-- summary (`state`, `stage`, `derived_json`) so the list never loads a run.

CREATE TABLE factory_items (
    id            TEXT PRIMARY KEY,
    workspace_id  TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    -- Per-workspace sequence behind the "F-<seq>" key; never reused.
    seq           INTEGER NOT NULL,
    title         TEXT NOT NULL,
    kind          TEXT NOT NULL DEFAULT 'feature',
    request       TEXT NOT NULL,
    repo_id       TEXT,
    repo_name     TEXT,
    base_branch   TEXT,
    depth         TEXT NOT NULL DEFAULT 'standard',
    autonomy      TEXT NOT NULL DEFAULT 'ask_before_ship',
    source_json   TEXT NOT NULL DEFAULT '{"kind":"manual","ref":null,"url":null}',
    provider      TEXT,
    model         TEXT,
    flow_run_id   TEXT,
    -- 'queued' … 'failed' (FactoryState); `stage` is FactoryStage.
    state         TEXT NOT NULL DEFAULT 'queued',
    stage         TEXT NOT NULL DEFAULT 'spec',
    -- The rest of the derived summary (now, waiting_on, stages, cost, pr,
    -- active_secs, result) as last computed from the run.
    derived_json  TEXT NOT NULL DEFAULT '{}',
    error         TEXT,
    -- Set when a person finished the item without a pull request.
    done_without_pr INTEGER NOT NULL DEFAULT 0,
    pr_draft      INTEGER NOT NULL DEFAULT 0,
    rev           INTEGER NOT NULL DEFAULT 1,
    created_by    TEXT NOT NULL,
    created_at    TEXT NOT NULL,
    updated_at    TEXT NOT NULL,
    finished_at   TEXT,
    -- DELETE archives: the row (and its seq) stays, the run is never touched.
    archived_at   TEXT,
    UNIQUE (workspace_id, seq)
);
CREATE INDEX idx_factory_items_ws ON factory_items (workspace_id, archived_at, updated_at);
CREATE INDEX idx_factory_items_run ON factory_items (flow_run_id);

-- Gates: derived from the run and stored, so a resolution (who, when, what)
-- outlives the condition that raised it. `gate_key` identifies the condition
-- (e.g. `question:<id>`); one OPEN gate per key.
CREATE TABLE factory_gates (
    id           TEXT PRIMARY KEY,
    item_id      TEXT NOT NULL REFERENCES factory_items(id) ON DELETE CASCADE,
    gate_key     TEXT NOT NULL,
    stage        TEXT NOT NULL,
    kind         TEXT NOT NULL,
    title        TEXT NOT NULL,
    body         TEXT NOT NULL DEFAULT '',
    ref_json     TEXT,
    actions_json TEXT NOT NULL DEFAULT '[]',
    status       TEXT NOT NULL DEFAULT 'open',
    created_at   TEXT NOT NULL,
    resolved_at  TEXT,
    resolved_by  TEXT,
    resolution   TEXT
);
CREATE INDEX idx_factory_gates_item ON factory_gates (item_id, status);

CREATE TABLE factory_log (
    id       INTEGER PRIMARY KEY AUTOINCREMENT,
    item_id  TEXT NOT NULL REFERENCES factory_items(id) ON DELETE CASCADE,
    at       TEXT NOT NULL,
    by_kind  TEXT NOT NULL,
    by_name  TEXT,
    text     TEXT NOT NULL,
    stage    TEXT
);
CREATE INDEX idx_factory_log_item ON factory_log (item_id, id);

-- A person's call on a run finding the run itself cannot record: `accepted`
-- (ships as a known issue, listed in the PR body) or `dismissed` after the
-- run settled.
CREATE TABLE factory_finding_marks (
    item_id    TEXT NOT NULL REFERENCES factory_items(id) ON DELETE CASCADE,
    finding_id TEXT NOT NULL,
    status     TEXT NOT NULL,
    note       TEXT,
    by_user    TEXT NOT NULL,
    at         TEXT NOT NULL,
    PRIMARY KEY (item_id, finding_id)
);
