-- CI/CD input steps (design ci-redesign §5).
--
-- `jenkins_controllers.prod_pattern`: the per-connection production pattern.
-- An input step whose message, id or stage name contains one of its
-- comma-separated words (case-insensitive) asks the person for the job's name
-- before it proceeds, also on a dev-tagged controller. Empty = only the
-- controller's `prod` tag counts. (Auto-approve narrowing, `args_match`,
-- arrived with 0268.)
-- Additive: an older daemon ignores the column; its inserts take the default.
ALTER TABLE jenkins_controllers ADD COLUMN prod_pattern TEXT NOT NULL DEFAULT 'prod';
