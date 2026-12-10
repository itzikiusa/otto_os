-- CI/CD input steps and the agent action tools (design ci-redesign §5, §10).
--
-- 1. `jenkins_controllers.prod_pattern`: the per-connection production
--    pattern. An input step whose message, id or stage name contains one of
--    its comma-separated words (case-insensitive) asks the person for the
--    job's name before it proceeds, also on a dev-tagged controller. Empty =
--    only the controller's `prod` tag counts.
-- 2. `mcp_auto_approve_rules.args_match`: an optional JSON object
--    `{ "<argument>": "<value>" }` that NARROWS a rule: it covers a call only
--    when every listed argument equals the call's resolved argument (e.g.
--    `{"controller_id": "...", "job": "team/app"}`). NULL = every call of
--    the target, as before. The unique index is widened with it, so one tool
--    can carry one rule per narrowing in the same scope.
-- Additive: an older daemon ignores both columns; its inserts take NULL /
-- the default, which keep today's behaviour.
ALTER TABLE jenkins_controllers ADD COLUMN prod_pattern TEXT NOT NULL DEFAULT 'prod';
ALTER TABLE mcp_auto_approve_rules ADD COLUMN args_match TEXT;
DROP INDEX IF EXISTS idx_mcp_auto_approve_unique;
CREATE UNIQUE INDEX IF NOT EXISTS idx_mcp_auto_approve_unique ON mcp_auto_approve_rules(
    scope, IFNULL(workspace_id, ''), IFNULL(session_id, ''), target_kind, target,
    IFNULL(args_match, '')
);
