-- Thread Flows work on their own branch in their own worktree (never in the
-- person's checkout). Rows from before stay NULL: those runs worked in the
-- checkout and only need to render.
ALTER TABLE thread_flow_runs ADD COLUMN branch TEXT;
ALTER TABLE thread_flow_runs ADD COLUMN base_branch TEXT;
ALTER TABLE thread_flow_runs ADD COLUMN base_sha TEXT;
ALTER TABLE thread_flow_runs ADD COLUMN worktree_path TEXT;
ALTER TABLE thread_flow_runs ADD COLUMN branches_json TEXT NOT NULL DEFAULT '[]';
ALTER TABLE thread_flow_runs ADD COLUMN branch_notice TEXT;
