-- Feature: CI/CD — versions per environment (design otto-ci-redesign §9).
-- Conventions: TEXT ULID ids, RFC3339 TEXT timestamps.
--
-- One saved preset set per Jenkins controller: the deploy repository, where
-- the version is read (file + dotted key) and the named environments, each a
-- branch template, a path template (folder or file inside the repository;
-- empty = root) and an optional Argo CD application template. `body` is
-- the JSON `otto_jenkins::envs::PresetSet`.
CREATE TABLE IF NOT EXISTS jenkins_env_presets (
    controller_id TEXT PRIMARY KEY REFERENCES jenkins_controllers(id) ON DELETE CASCADE,
    body          TEXT NOT NULL,
    updated_by    TEXT REFERENCES users(id) ON DELETE SET NULL,
    updated_at    TEXT NOT NULL
);

-- A job's link (optional; a job without one has no Environments tab): its
-- deploy name and project (the template fillers), an optional source
-- repository (+ monorepo path) and releases filter, and any per-job override. `body` is the
-- JSON `otto_jenkins::envs::JobLink` (room for more deployments later).
CREATE TABLE IF NOT EXISTS jenkins_job_links (
    controller_id TEXT NOT NULL REFERENCES jenkins_controllers(id) ON DELETE CASCADE,
    job           TEXT NOT NULL,
    body          TEXT NOT NULL,
    updated_by    TEXT REFERENCES users(id) ON DELETE SET NULL,
    updated_at    TEXT NOT NULL,
    PRIMARY KEY (controller_id, job)
);
