-- Thread Flows. Older daemons can continue to use the same database.

CREATE TABLE IF NOT EXISTS thread_flow_presets (
    id TEXT PRIMARY KEY,
    workspace_id TEXT,
    name TEXT NOT NULL,
    description TEXT NOT NULL,
    category TEXT NOT NULL CHECK (category IN ('feature', 'performance', 'review', 'testing', 'debugging', 'refactor', 'security', 'docs', 'release', 'custom')),
    icon TEXT NOT NULL DEFAULT 'split',
    shortcut TEXT,
    builtin INTEGER NOT NULL DEFAULT 0,
    config_json TEXT NOT NULL,
    created_by TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS thread_flow_runs (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL,
    root_session_id TEXT,
    preset_id TEXT NOT NULL,
    preset_name TEXT NOT NULL,
    title TEXT NOT NULL,
    prompt TEXT NOT NULL,
    cwd TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('queued', 'running', 'waiting_input', 'paused', 'completed', 'failed', 'cancelled')),
    current_step_id TEXT,
    current_iteration INTEGER NOT NULL DEFAULT 0,
    config_json TEXT NOT NULL,
    external_links_json TEXT NOT NULL DEFAULT '[]',
    skills_json TEXT NOT NULL DEFAULT '[]',
    instructions TEXT NOT NULL DEFAULT '',
    context_digest_json TEXT,
    metrics_json TEXT NOT NULL DEFAULT '{}',
    summary_markdown TEXT,
    comparison_json TEXT,
    error_message TEXT,
    created_by TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    finished_at TEXT
);

CREATE TABLE IF NOT EXISTS thread_flow_steps (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES thread_flow_runs(id) ON DELETE CASCADE,
    step_key TEXT NOT NULL,
    title TEXT NOT NULL,
    step_order INTEGER NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('pending', 'running', 'waiting_input', 'completed', 'skipped', 'failed')),
    delegated_to_ai INTEGER NOT NULL DEFAULT 0,
    iteration INTEGER NOT NULL DEFAULT 0,
    budget_secs INTEGER NOT NULL DEFAULT 600,
    active_secs INTEGER NOT NULL DEFAULT 0,
    lock_wait_secs INTEGER NOT NULL DEFAULT 0,
    output_summary TEXT,
    started_at TEXT,
    finished_at TEXT
);

CREATE TABLE IF NOT EXISTS thread_flow_tasks (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES thread_flow_runs(id) ON DELETE CASCADE,
    seq INTEGER NOT NULL,
    title TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    owned_files_json TEXT NOT NULL DEFAULT '[]',
    status TEXT NOT NULL CHECK (status IN ('pending', 'in_progress', 'needs_input', 'ready_for_review', 'in_review', 'needs_fixes', 'done', 'skipped')),
    assigned_provider TEXT,
    assigned_model TEXT,
    assigned_session_id TEXT,
    worktree_path TEXT,
    required_skills_json TEXT NOT NULL DEFAULT '[]',
    skill_checks_json TEXT NOT NULL DEFAULT '[]',
    review_notes TEXT,
    fix_attempts INTEGER NOT NULL DEFAULT 0,
    tokens_used INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS thread_flow_questions (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES thread_flow_runs(id) ON DELETE CASCADE,
    task_id TEXT,
    step_key TEXT,
    question TEXT NOT NULL,
    context TEXT NOT NULL DEFAULT '',
    options_json TEXT NOT NULL DEFAULT '[]',
    status TEXT NOT NULL CHECK (status IN ('open', 'answered_user', 'answered_ai', 'dismissed')),
    answer TEXT,
    answered_by TEXT,
    blocking INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    answered_at TEXT
);

CREATE TABLE IF NOT EXISTS thread_flow_findings (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES thread_flow_runs(id) ON DELETE CASCADE,
    round INTEGER NOT NULL DEFAULT 1,
    lens TEXT NOT NULL,
    severity TEXT NOT NULL CHECK (severity IN ('blocker', 'major', 'minor', 'note')),
    title TEXT NOT NULL,
    file_path TEXT NOT NULL DEFAULT '',
    line_start INTEGER,
    symbol TEXT,
    claim TEXT NOT NULL,
    evidence TEXT NOT NULL DEFAULT '',
    fingerprint TEXT NOT NULL,
    duplicate_of TEXT,
    status TEXT NOT NULL CHECK (status IN ('unverified', 'verified', 'refuted', 'deduped', 'assigned', 'fixed', 'reverified')),
    verifier_note TEXT,
    assigned_task_id TEXT,
    reviewer_session_id TEXT,
    fixer_session_id TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS thread_flow_agents (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES thread_flow_runs(id) ON DELETE CASCADE,
    role TEXT NOT NULL CHECK (role IN ('conductor', 'planner', 'plan_reviewer', 'scanner', 'implementer', 'task_reviewer', 'lens_reviewer', 'skeptic', 'fixer', 'summarizer')),
    label TEXT NOT NULL,
    provider TEXT NOT NULL,
    model TEXT,
    session_id TEXT,
    task_id TEXT,
    lens TEXT,
    worktree_path TEXT,
    status TEXT NOT NULL CHECK (status IN ('queued', 'running', 'waiting_lock', 'waiting_input', 'stalled', 'done', 'failed', 'cancelled')),
    activity TEXT NOT NULL DEFAULT '',
    budget_secs INTEGER NOT NULL DEFAULT 600,
    active_secs INTEGER NOT NULL DEFAULT 0,
    lock_wait_secs INTEGER NOT NULL DEFAULT 0,
    tokens_in INTEGER NOT NULL DEFAULT 0,
    tokens_out INTEGER NOT NULL DEFAULT 0,
    tokens_cached INTEGER NOT NULL DEFAULT 0,
    last_heartbeat_at TEXT NOT NULL,
    started_at TEXT NOT NULL,
    finished_at TEXT
);

CREATE TABLE IF NOT EXISTS thread_flow_events (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    run_id TEXT NOT NULL REFERENCES thread_flow_runs(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS thread_flow_presets_workspace ON thread_flow_presets (workspace_id);

CREATE INDEX IF NOT EXISTS thread_flow_runs_workspace ON thread_flow_runs (workspace_id, created_at DESC, id DESC);

CREATE INDEX IF NOT EXISTS thread_flow_runs_session ON thread_flow_runs (workspace_id, root_session_id, created_at DESC);

CREATE INDEX IF NOT EXISTS thread_flow_runs_status ON thread_flow_runs (status, workspace_id);

CREATE INDEX IF NOT EXISTS thread_flow_steps_run ON thread_flow_steps (run_id, step_order);

CREATE INDEX IF NOT EXISTS thread_flow_tasks_run ON thread_flow_tasks (run_id, seq);

CREATE INDEX IF NOT EXISTS thread_flow_questions_run ON thread_flow_questions (run_id, status, created_at);

CREATE INDEX IF NOT EXISTS thread_flow_findings_run ON thread_flow_findings (run_id, round, fingerprint);

CREATE INDEX IF NOT EXISTS thread_flow_agents_run ON thread_flow_agents (run_id, started_at);

CREATE INDEX IF NOT EXISTS thread_flow_events_run ON thread_flow_events (run_id, seq);
