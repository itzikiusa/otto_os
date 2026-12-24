-- Message connections of the API client: RabbitMQ and ActiveMQ brokers a message
-- can be delivered to. Kafka clusters (broker_clusters) and AWS accounts
-- (aws_accounts) are used where they are and never copied here. A saved
-- message itself is an ordinary api_requests row (extras.transport =
-- 'message'), so the previous build still opens a collection that holds one.
-- A new table only. The password and the client key live in the Keychain.
CREATE TABLE message_connections (
    id                 TEXT PRIMARY KEY,
    workspace_id       TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    -- rabbitmq | activemq
    kind               TEXT NOT NULL,
    -- ActiveMQ only: classic | artemis
    flavour            TEXT,
    name               TEXT NOT NULL,
    -- dev | staging | prod
    environment        TEXT NOT NULL DEFAULT 'dev',
    -- Comma-separated `host` or `host:port`; the first that answers is used.
    hosts              TEXT NOT NULL,
    port               INTEGER NOT NULL,
    vhost              TEXT NOT NULL DEFAULT '',
    username           TEXT NOT NULL DEFAULT '',
    tls                INTEGER NOT NULL DEFAULT 0,
    -- Public certificates only.
    ca_pem             TEXT,
    client_cert_pem    TEXT,
    -- Keychain key of {password, client_key}; NULL when there is neither.
    secret_ref         TEXT,
    has_password       INTEGER NOT NULL DEFAULT 0,
    has_client_key     INTEGER NOT NULL DEFAULT 0,
    -- Reached through an SSH connection or a Kubernetes route, never both.
    ssh_connection_id  TEXT,
    k8s_route_json     TEXT,
    created_by         TEXT NOT NULL REFERENCES users(id),
    created_at         TEXT NOT NULL,
    updated_at         TEXT NOT NULL
);
CREATE INDEX idx_message_connections_ws ON message_connections(workspace_id);
