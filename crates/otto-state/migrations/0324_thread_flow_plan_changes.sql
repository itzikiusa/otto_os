-- A Thread Flow's plan can change while it runs: which repositories, tasks and
-- checks were added, edited or dropped, who asked, why and who agreed.
-- A nullable addition only: the previous build ignores it.
ALTER TABLE thread_flow_runs ADD COLUMN plan_changes_json TEXT;
