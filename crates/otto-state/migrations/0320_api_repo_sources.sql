-- "API from a repository": which repository an API-client collection was read
-- from, at which commit, the full spec, and what was generated for each
-- operation (an update compares a request with it to know what the person
-- changed). New tables only, so the previous build keeps working; it shows the
-- collection like any other. No secret is ever stored here: logins are
-- variable names, and secret-looking examples are replaced before the insert.
CREATE TABLE api_repo_sources (
    collection_id  TEXT PRIMARY KEY REFERENCES api_collections(id) ON DELETE CASCADE,
    -- The repository Otto knows; NULL for a picked folder. No foreign key: a
    -- repository removed from Otto leaves the collection and its folder.
    repo_id        TEXT,
    root_path      TEXT NOT NULL,
    name           TEXT NOT NULL,
    slug           TEXT NOT NULL,
    branch         TEXT,
    commit_sha     TEXT,
    environment_id TEXT REFERENCES api_environments(id) ON DELETE SET NULL,
    spec_json      TEXT NOT NULL,
    report_json    TEXT NOT NULL,
    -- A draft of the "Fill gaps" step that waits for the person.
    gaps_json      TEXT,
    created_by     TEXT,
    created_at     TEXT NOT NULL,
    updated_at     TEXT NOT NULL
);

CREATE TABLE api_repo_operations (
    collection_id  TEXT NOT NULL REFERENCES api_repo_sources(collection_id) ON DELETE CASCADE,
    -- "METHOD /path/{param}".
    op_key         TEXT NOT NULL,
    -- NULL once the person deleted the request.
    request_id     TEXT REFERENCES api_requests(id) ON DELETE SET NULL,
    fingerprint    TEXT NOT NULL,
    generated_json TEXT NOT NULL,
    source_json    TEXT NOT NULL,
    -- Parts an agent proposed and the person accepted.
    agent_json     TEXT,
    -- The route left the code (the request stays).
    removed        INTEGER NOT NULL DEFAULT 0,
    last_change    TEXT,
    PRIMARY KEY (collection_id, op_key)
);
CREATE INDEX idx_api_repo_operations_request ON api_repo_operations(request_id);
CREATE INDEX idx_api_repo_sources_environment ON api_repo_sources(environment_id);
