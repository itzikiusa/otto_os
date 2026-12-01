CREATE TABLE IF NOT EXISTS ide_security_edge_providers (
    project_id TEXT NOT NULL,
    provider TEXT NOT NULL,
    resource_id TEXT NOT NULL,
    label TEXT NOT NULL DEFAULT '',
    account_id TEXT NOT NULL DEFAULT '',
    extra_json TEXT NOT NULL DEFAULT '{}',
    token_key TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (project_id, provider)
);
