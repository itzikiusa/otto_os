//! RabbitMQ and ActiveMQ connections of the API client's messages.
//!
//! Plain rows: `otto-messaging` owns their meaning. A password or client key
//! is never here, only the Keychain key that holds them.

use chrono::{DateTime, Utc};
use otto_core::k8s_route::ForwardTarget;
use otto_core::{new_id, Error, Id, Result};
use sqlx::sqlite::SqliteRow;
use sqlx::Row;

use crate::convert::{dberr, fmt, ts};
use crate::DbPool;

#[derive(Clone)]
pub struct MessageConnectionsRepo {
    pool: DbPool,
}

/// A stored connection.
#[derive(Debug, Clone)]
pub struct MessageConnectionRow {
    pub id: Id,
    pub workspace_id: Id,
    pub fields: MessageConnectionFields,
    pub created_by: Id,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Everything an edit replaces.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MessageConnectionFields {
    /// `rabbitmq` | `activemq`.
    pub kind: String,
    /// `classic` | `artemis`, ActiveMQ only.
    pub flavour: Option<String>,
    pub name: String,
    pub environment: String,
    pub hosts: String,
    pub port: u16,
    pub vhost: String,
    pub username: String,
    pub tls: bool,
    pub ca_pem: Option<String>,
    pub client_cert_pem: Option<String>,
    pub secret_ref: Option<String>,
    pub has_password: bool,
    pub has_client_key: bool,
    pub ssh_connection_id: Option<Id>,
    pub k8s_route: Option<ForwardTarget>,
}

fn from_row(r: &SqliteRow) -> Result<MessageConnectionRow> {
    let route: Option<String> = r.get("k8s_route_json");
    let port: i64 = r.get("port");
    Ok(MessageConnectionRow {
        id: r.get("id"),
        workspace_id: r.get("workspace_id"),
        fields: MessageConnectionFields {
            kind: r.get("kind"),
            flavour: r.get("flavour"),
            name: r.get("name"),
            environment: r.get("environment"),
            hosts: r.get("hosts"),
            port: u16::try_from(port)
                .map_err(|_| Error::Internal(format!("message connection port {port}")))?,
            vhost: r.get("vhost"),
            username: r.get("username"),
            tls: r.get::<i64, _>("tls") != 0,
            ca_pem: r.get("ca_pem"),
            client_cert_pem: r.get("client_cert_pem"),
            secret_ref: r.get("secret_ref"),
            has_password: r.get::<i64, _>("has_password") != 0,
            has_client_key: r.get::<i64, _>("has_client_key") != 0,
            ssh_connection_id: r.get("ssh_connection_id"),
            // A route that no longer parses must not turn into a direct dial.
            k8s_route: route
                .map(|json| serde_json::from_str(&json))
                .transpose()
                .map_err(|e| Error::Internal(format!("message connection route: {e}")))?,
        },
        created_by: r.get("created_by"),
        created_at: ts(&r.get::<String, _>("created_at"))?,
        updated_at: ts(&r.get::<String, _>("updated_at"))?,
    })
}

fn route_json(f: &MessageConnectionFields) -> Result<Option<String>> {
    f.k8s_route
        .as_ref()
        .map(serde_json::to_string)
        .transpose()
        .map_err(|e| Error::Internal(format!("message connection route: {e}")))
}

impl MessageConnectionsRepo {
    pub fn new(pool: DbPool) -> Self {
        Self { pool }
    }

    /// Every connection, by name. The caller keeps the workspaces it reaches.
    pub async fn list(&self) -> Result<Vec<MessageConnectionRow>> {
        sqlx::query("SELECT * FROM message_connections ORDER BY name COLLATE NOCASE, id")
            .fetch_all(&self.pool)
            .await
            .map_err(dberr("message connections"))?
            .iter()
            .map(from_row)
            .collect()
    }

    pub async fn get(&self, id: &Id) -> Result<MessageConnectionRow> {
        let row = sqlx::query("SELECT * FROM message_connections WHERE id = ?")
            .bind(id)
            .fetch_one(&self.pool)
            .await
            .map_err(dberr("message connection"))?;
        from_row(&row)
    }

    pub async fn insert(
        &self,
        workspace_id: &Id,
        created_by: &Id,
        f: &MessageConnectionFields,
    ) -> Result<MessageConnectionRow> {
        let (id, now) = (new_id(), fmt(Utc::now()));
        sqlx::query(
            "INSERT INTO message_connections (id, workspace_id, kind, flavour, name, environment, \
             hosts, port, vhost, username, tls, ca_pem, client_cert_pem, secret_ref, has_password, \
             has_client_key, ssh_connection_id, k8s_route_json, created_by, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(workspace_id)
        .bind(&f.kind)
        .bind(&f.flavour)
        .bind(&f.name)
        .bind(&f.environment)
        .bind(&f.hosts)
        .bind(i64::from(f.port))
        .bind(&f.vhost)
        .bind(&f.username)
        .bind(i64::from(f.tls))
        .bind(&f.ca_pem)
        .bind(&f.client_cert_pem)
        .bind(&f.secret_ref)
        .bind(i64::from(f.has_password))
        .bind(i64::from(f.has_client_key))
        .bind(&f.ssh_connection_id)
        .bind(route_json(f)?)
        .bind(created_by)
        .bind(&now)
        .bind(&now)
        .execute(&self.pool)
        .await
        .map_err(dberr("save message connection"))?;
        self.get(&id).await
    }

    pub async fn update(
        &self,
        id: &Id,
        f: &MessageConnectionFields,
    ) -> Result<MessageConnectionRow> {
        let done = sqlx::query(
            "UPDATE message_connections SET kind = ?, flavour = ?, name = ?, environment = ?, \
             hosts = ?, port = ?, vhost = ?, username = ?, tls = ?, ca_pem = ?, \
             client_cert_pem = ?, secret_ref = ?, has_password = ?, has_client_key = ?, \
             ssh_connection_id = ?, k8s_route_json = ?, updated_at = ? WHERE id = ?",
        )
        .bind(&f.kind)
        .bind(&f.flavour)
        .bind(&f.name)
        .bind(&f.environment)
        .bind(&f.hosts)
        .bind(i64::from(f.port))
        .bind(&f.vhost)
        .bind(&f.username)
        .bind(i64::from(f.tls))
        .bind(&f.ca_pem)
        .bind(&f.client_cert_pem)
        .bind(&f.secret_ref)
        .bind(i64::from(f.has_password))
        .bind(i64::from(f.has_client_key))
        .bind(&f.ssh_connection_id)
        .bind(route_json(f)?)
        .bind(fmt(Utc::now()))
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(dberr("save message connection"))?;
        if done.rows_affected() == 0 {
            return Err(Error::NotFound("message connection".into()));
        }
        self.get(id).await
    }

    pub async fn delete(&self, id: &Id) -> Result<()> {
        let done = sqlx::query("DELETE FROM message_connections WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("delete message connection"))?;
        if done.rows_affected() == 0 {
            return Err(Error::NotFound("message connection".into()));
        }
        Ok(())
    }

    /// The name of the connection a message goes to, whichever list it lives
    /// in — for texts that must not repeat a label an agent wrote. `kind` is
    /// the message target's kind.
    pub async fn target_name(&self, kind: &str, id: &str) -> Option<String> {
        let sql = match kind {
            "kafka" => "SELECT name FROM broker_clusters WHERE id = ?",
            "sqs" => "SELECT name FROM aws_accounts WHERE id = ?",
            "rabbitmq" | "activemq" => "SELECT name FROM message_connections WHERE id = ?",
            _ => return None,
        };
        sqlx::query_scalar(sql)
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .ok()
            .flatten()
    }
}
