-- Add 'none' to the k8s_monitor_configs.transport CHECK constraint.
--
-- Clusters whose RBAC denies both `pods/proxy` and `pods/portforward` can still
-- be monitored via the Kubernetes API (pod status, restarts, events) and
-- metrics-server (CPU + working-set memory). `'none'` lets operators select
-- API + metrics-server monitoring explicitly without running HTTP pod probes.
--
-- SQLite cannot ALTER a CHECK in place, so the table is rebuilt (create-new →
-- copy → drop → rename), keeping every column from 0116 + 0117 + 0118 + 0125.
-- Nothing references k8s_monitor_configs by foreign key.
CREATE TABLE k8s_monitor_configs_new (
    cluster_id        TEXT PRIMARY KEY REFERENCES k8s_clusters(id) ON DELETE CASCADE,
    enabled           INTEGER NOT NULL DEFAULT 0,
    interval_secs     INTEGER NOT NULL DEFAULT 60,
    namespaces_json   TEXT NOT NULL DEFAULT '[]',
    probes_json       TEXT NOT NULL DEFAULT '[]',
    exclusions_json   TEXT NOT NULL DEFAULT '[]',
    transport         TEXT NOT NULL DEFAULT 'auto' CHECK (transport IN ('auto', 'proxy', 'port_forward', 'none')),
    concurrency       INTEGER NOT NULL DEFAULT 8,
    retention_days    INTEGER NOT NULL DEFAULT 14,
    updated_at        TEXT NOT NULL,
    series_cap        INTEGER NOT NULL DEFAULT 1500,
    metrics_server    INTEGER NOT NULL DEFAULT 1,
    request_labels    INTEGER NOT NULL DEFAULT 0,
    saved_probes_json TEXT NOT NULL DEFAULT '[]'
);

INSERT INTO k8s_monitor_configs_new
    (cluster_id, enabled, interval_secs, namespaces_json, probes_json, exclusions_json,
     transport, concurrency, retention_days, updated_at, series_cap, metrics_server, request_labels,
     saved_probes_json)
SELECT
    cluster_id, enabled, interval_secs, namespaces_json, probes_json, exclusions_json,
    transport, concurrency, retention_days, updated_at, series_cap, metrics_server, request_labels,
    '[]'
FROM k8s_monitor_configs;

DROP TABLE k8s_monitor_configs;
ALTER TABLE k8s_monitor_configs_new RENAME TO k8s_monitor_configs;
