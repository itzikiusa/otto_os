//! The connections a message can go to. Kafka clusters and AWS accounts are read
//! where they live; RabbitMQ and ActiveMQ connections are kept here, their
//! password and client key in the Keychain.

use std::sync::Arc;
use std::time::Instant;

use otto_core::domain::{Environment, User};
use otto_core::secrets::{
    delete_async, get_async, require_secret_for_moved_address, swap_secret, SecretStore,
};
use otto_core::{Error, Id, Result};
use otto_state::{MessageConnectionFields, MessageConnectionRow, MessageConnectionsRepo};
use serde::{Deserialize, Serialize};

use crate::dial::{self, Asker, Endpoint};
use crate::types::*;
use crate::{activemq, rabbitmq, reason, MessagingCtx, Sender, SharedConnection};

const NAME_MAX: usize = 120;
const PEM_MAX: usize = 64 * 1024;
const SECRET_KEY: &str = "otto.message.connection";

/// What the Keychain item holds.
#[derive(Default, Clone, PartialEq, Serialize, Deserialize)]
struct Secrets {
    #[serde(default)]
    password: String,
    #[serde(default)]
    client_key: String,
}

impl Secrets {
    fn is_empty(&self) -> bool {
        self.password.is_empty() && self.client_key.is_empty()
    }

    fn encode(&self) -> Result<String> {
        serde_json::to_string(self).map_err(|e| Error::Internal(format!("connection secret: {e}")))
    }
}

async fn stored_secrets(
    store: &Arc<dyn SecretStore>,
    fields: &MessageConnectionFields,
) -> Result<Secrets> {
    let lost = || {
        let what = if fields.has_password {
            "password"
        } else {
            "client key"
        };
        Error::Invalid(format!(
            "the {what} of '{}' is not in this computer's Keychain: enter it again",
            fields.name
        ))
    };
    let Some(key) = &fields.secret_ref else {
        // Restored from an archive, which carries no secrets.
        if fields.has_password || fields.has_client_key {
            return Err(lost());
        }
        return Ok(Secrets::default());
    };
    let value = get_async(store, key).await?.ok_or_else(lost)?;
    // Never quote the value back in an error.
    serde_json::from_str(&value)
        .map_err(|_| Error::Internal("the stored connection secret can't be read".into()))
}

fn repo(ctx: &dyn MessagingCtx) -> MessageConnectionsRepo {
    MessageConnectionsRepo::new(ctx.pool())
}

fn shared(kind: BrokerKind, c: SharedConnection) -> MessageConnection {
    MessageConnection {
        kind,
        id: c.id,
        name: c.name,
        environment: c.environment,
        read_only: c.read_only,
        summary: c.summary,
        region: c.region,
        settings: None,
    }
}

fn own(row: MessageConnectionRow) -> Result<MessageConnection> {
    let f = row.fields;
    let kind = BrokerKind::parse(&f.kind)
        .ok_or_else(|| Error::Internal(format!("message connection kind '{}'", f.kind)))?;
    let summary = match &f.k8s_route {
        Some(route) => route.label(),
        None => dial::parse_hosts(&f.hosts, f.port)
            .map(|hosts| {
                hosts
                    .iter()
                    .map(|(host, port)| format!("{host}:{port}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_else(|_| f.hosts.clone()),
    };
    Ok(MessageConnection {
        kind,
        id: row.id,
        name: f.name,
        // An environment this build does not know must not lose its guard.
        environment: Environment::parse(&f.environment).unwrap_or(Environment::Prod),
        read_only: false,
        summary,
        region: None,
        settings: Some(ConnectionSettings {
            workspace_id: row.workspace_id,
            flavour: f.flavour,
            hosts: f.hosts,
            port: f.port,
            vhost: f.vhost,
            username: f.username,
            has_password: f.has_password,
            tls: f.tls,
            ca_pem: f.ca_pem,
            client_cert_pem: f.client_cert_pem,
            has_client_key: f.has_client_key,
            ssh_connection_id: f.ssh_connection_id,
            k8s_route: f.k8s_route,
        }),
    })
}

/// Every connection `user` can send with from workspace `wid`. A list that
/// can't be read is named, the others are still shown.
pub async fn list(ctx: &dyn MessagingCtx, user: &User, wid: &Id) -> Result<MessageConnections> {
    let engine = ctx.engine();
    let reach = engine.repo_for(&user.id).await?;
    let own_repo = repo(ctx);
    let (kafka, aws, rows) = tokio::join!(
        ctx.kafka_clusters(user, wid),
        ctx.aws_accounts(user),
        own_repo.list(),
    );
    let mut out = MessageConnections {
        connections: Vec::new(),
        problems: Vec::new(),
    };
    for (kind, found) in [(BrokerKind::Kafka, kafka), (BrokerKind::Sqs, aws)] {
        match found {
            Ok(found) => out
                .connections
                .extend(found.into_iter().map(|c| shared(kind, c))),
            Err(e) => out.problems.push(ConnectionsProblem {
                kind,
                message: reason(&e),
            }),
        }
    }
    for row in rows? {
        if reach.reaches(&row.workspace_id, wid) {
            out.connections.push(own(row)?);
        }
    }
    Ok(out)
}

/// The stored connection `id`, within the workspaces `user` reaches.
async fn stored(
    ctx: &dyn MessagingCtx,
    user: &User,
    wid: &Id,
    id: &Id,
) -> Result<MessageConnectionRow> {
    let row = repo(ctx).get(id).await?;
    let reach = ctx.engine().repo_for(&user.id).await?;
    if !reach.reaches(&row.workspace_id, wid) {
        return Err(Error::NotFound("message connection".into()));
    }
    Ok(row)
}

/// The connection of `target`, once `user` may send with it.
pub async fn sendable(
    ctx: &dyn MessagingCtx,
    user: &User,
    wid: &Id,
    target: &MessageTarget,
) -> Result<MessageConnection> {
    let id = target.connection_id();
    match target.kind() {
        BrokerKind::Kafka => Ok(shared(
            BrokerKind::Kafka,
            ctx.kafka_cluster(user, id).await?,
        )),
        BrokerKind::Sqs => Ok(shared(BrokerKind::Sqs, ctx.aws_account(user, id).await?)),
        kind => {
            let connection = own(stored(ctx, user, wid, id).await?)?;
            if connection.kind != kind {
                return Err(Error::Invalid(format!(
                    "'{}' is a {} connection",
                    connection.name,
                    connection.kind.title()
                )));
            }
            Ok(connection)
        }
    }
}

/// Connect to a RabbitMQ or ActiveMQ broker: the first host that answers.
async fn open_endpoint(
    ctx: &dyn MessagingCtx,
    wid: &Id,
    asker: Asker<'_>,
    kind: BrokerKind,
    endpoint: &Endpoint,
) -> Result<Box<dyn Sender>> {
    let mut failures = Vec::new();
    for (host, port) in dial::hosts(&endpoint.fields)? {
        let attempt = async {
            let dialed = dial::dial(ctx, wid, asker, endpoint, &host, port).await?;
            let sender: Box<dyn Sender> = match kind {
                BrokerKind::Rabbitmq => Box::new(rabbitmq::open(dialed, endpoint).await?),
                BrokerKind::Activemq => Box::new(activemq::open(dialed, endpoint, &host).await?),
                _ => return Err(Error::Internal("not a broker Otto dials".into())),
            };
            Ok(sender)
        };
        match attempt.await {
            Ok(sender) => return Ok(sender),
            // Nothing was sent yet, so another host may be tried.
            Err(Error::Upstream(e)) => failures.push(format!("{host}:{port}: {e}")),
            Err(e) => return Err(e),
        }
    }
    Err(Error::Upstream(failures.join("; ")))
}

/// [`open_endpoint`] for the stored connection `id`.
pub async fn open(
    ctx: &dyn MessagingCtx,
    wid: &Id,
    asker: Asker<'_>,
    kind: BrokerKind,
    id: &Id,
) -> Result<Box<dyn Sender>> {
    let row = stored(ctx, asker.user, wid, id).await?;
    let secrets = stored_secrets(ctx.engine().secrets(), &row.fields).await?;
    let endpoint = Endpoint {
        fields: row.fields,
        password: secrets.password,
        client_key: secrets.client_key,
    };
    open_endpoint(ctx, wid, asker, kind, &endpoint).await
}

fn default_port(kind: BrokerKind, tls: bool) -> u16 {
    match (kind, tls) {
        (BrokerKind::Rabbitmq, false) => 5672,
        (BrokerKind::Rabbitmq, true) => 5671,
        (_, false) => 61613,
        (_, true) => 61614,
    }
}

fn pem(text: Option<String>) -> Result<Option<String>> {
    let text = text.map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
    match text {
        Some(t) if t.len() > PEM_MAX => Err(Error::Invalid("the certificate is too large".into())),
        Some(t) if t.contains("PRIVATE KEY") => Err(Error::Invalid(
            "a certificate field holds a private key: put it in the client key field, which goes \
             to the Keychain"
                .into(),
        )),
        other => Ok(other),
    }
}

/// Check a form and join it with what is stored: the row to write, without
/// `secret_ref`, and the secrets that go with it.
fn merge(
    req: UpsertMessageConnectionReq,
    existing: Option<(&MessageConnectionFields, &Secrets)>,
) -> Result<(MessageConnectionFields, Secrets)> {
    let kind = req.kind;
    if !matches!(kind, BrokerKind::Rabbitmq | BrokerKind::Activemq) {
        return Err(Error::Invalid(format!(
            "{} connections are kept on their own page",
            kind.title()
        )));
    }
    let name = req.name.trim().to_string();
    if name.is_empty() || name.chars().count() > NAME_MAX {
        return Err(Error::Invalid(format!(
            "give the connection a name of at most {NAME_MAX} characters"
        )));
    }
    if req.ssh_connection_id.is_some() && req.k8s_route.is_some() {
        return Err(Error::Invalid(
            "a connection goes through SSH or through Kubernetes, not both".into(),
        ));
    }
    let k8s_route = req.k8s_route.map(|route| route.validated()).transpose()?;
    let flavour = match kind {
        BrokerKind::Activemq => match req.flavour.as_deref().unwrap_or("classic") {
            known @ ("classic" | "artemis") => Some(known.to_string()),
            other => {
                return Err(Error::Invalid(format!(
                    "'{other}' is not an ActiveMQ version (classic or artemis)"
                )))
            }
        },
        _ => None,
    };
    for (what, text) in [("virtual host", &req.vhost), ("user", &req.username)] {
        if text.len() > 255 || text.chars().any(char::is_control) {
            return Err(Error::Invalid(format!("the {what} is not valid")));
        }
    }
    let port = req.port.unwrap_or_else(|| default_port(kind, req.tls));
    if port == 0 {
        return Err(Error::Invalid("port must be 1-65535".into()));
    }
    let mut fields = MessageConnectionFields {
        kind: kind.as_str().into(),
        flavour,
        name,
        environment: req.environment.as_str().into(),
        hosts: req.hosts.trim().to_string(),
        port,
        vhost: req.vhost.trim().to_string(),
        username: req.username.trim().to_string(),
        tls: req.tls,
        ca_pem: pem(req.ca_pem)?,
        client_cert_pem: pem(req.client_cert_pem)?,
        secret_ref: None,
        has_password: false,
        has_client_key: false,
        ssh_connection_id: req.ssh_connection_id.filter(|id| !id.is_empty()),
        k8s_route,
    };
    dial::hosts(&fields)?;

    let mut secrets = Secrets::default();
    if let Some((old, stored)) = existing {
        // The password was given for that place, over that kind of line.
        let moved = old.kind != fields.kind
            || old.hosts != fields.hosts
            || old.port != fields.port
            || old.ssh_connection_id != fields.ssh_connection_id
            || old.k8s_route != fields.k8s_route
            || (old.tls && !fields.tls)
            || old.ca_pem != fields.ca_pem;
        require_secret_for_moved_address(
            moved,
            req.password.is_some(),
            !stored.password.is_empty(),
        )?;
        secrets = stored.clone();
    }
    if let Some(password) = req.password {
        secrets.password = password;
    }
    if let Some(key) = req.client_key {
        secrets.client_key = key.trim().to_string();
    }
    fields.has_password = !secrets.password.is_empty();
    fields.has_client_key = !secrets.client_key.is_empty();
    if fields.tls {
        // Bad certificates are told now, not at the first send.
        dial::connector(&Endpoint {
            fields: fields.clone(),
            password: String::new(),
            client_key: secrets.client_key.clone(),
        })?;
    }
    Ok((fields, secrets))
}

/// Write `fields` with `secrets` in the Keychain first, so a row never points
/// at a secret that is not there.
async fn save<F, Fut>(
    store: &Arc<dyn SecretStore>,
    mut fields: MessageConnectionFields,
    secrets: &Secrets,
    old_ref: Option<&str>,
    write: F,
) -> Result<MessageConnectionRow>
where
    F: FnOnce(MessageConnectionFields) -> Fut,
    Fut: std::future::Future<Output = Result<MessageConnectionRow>>,
{
    if secrets.is_empty() {
        fields.secret_ref = None;
        let row = write(fields).await?;
        if let Some(old) = old_ref {
            let _ = delete_async(store, old).await;
        }
        return Ok(row);
    }
    swap_secret(store, SECRET_KEY, old_ref, &secrets.encode()?, |key| {
        fields.secret_ref = Some(key);
        write(fields)
    })
    .await
}

pub async fn create(
    ctx: &dyn MessagingCtx,
    user: &User,
    wid: &Id,
    req: UpsertMessageConnectionReq,
) -> Result<MessageConnection> {
    let engine = ctx.engine();
    engine.require_editor(user, wid).await?;
    let (fields, secrets) = merge(req, None)?;
    let repo = repo(ctx);
    let row = save(
        engine.secrets(),
        fields,
        &secrets,
        None,
        |fields| async move { repo.insert(wid, &user.id, &fields).await },
    )
    .await?;
    own(row)
}

pub async fn update(
    ctx: &dyn MessagingCtx,
    user: &User,
    wid: &Id,
    id: &Id,
    req: UpsertMessageConnectionReq,
) -> Result<MessageConnection> {
    let engine = ctx.engine();
    let row = stored(ctx, user, wid, id).await?;
    engine.require_editor(user, &row.workspace_id).await?;
    let old = current_secrets(engine.secrets(), &row.fields, &req).await?;
    let (fields, secrets) = merge(req, Some((&row.fields, &old)))?;
    let repo = repo(ctx);
    let old_ref = row.fields.secret_ref.as_deref();
    let row = save(
        engine.secrets(),
        fields,
        &secrets,
        old_ref,
        |fields| async move { repo.update(id, &fields).await },
    )
    .await?;
    own(row)
}

/// The stored secrets an edit builds on. A lost Keychain item must not keep a
/// person from typing the password again.
async fn current_secrets(
    store: &Arc<dyn SecretStore>,
    fields: &MessageConnectionFields,
    req: &UpsertMessageConnectionReq,
) -> Result<Secrets> {
    match stored_secrets(store, fields).await {
        Ok(secrets) => Ok(secrets),
        Err(_) if req.password.is_some() => Ok(Secrets::default()),
        Err(e) => Err(e),
    }
}

/// A copy to change: same settings, its own secret.
pub async fn duplicate(
    ctx: &dyn MessagingCtx,
    user: &User,
    wid: &Id,
    id: &Id,
) -> Result<MessageConnection> {
    let engine = ctx.engine();
    let row = stored(ctx, user, wid, id).await?;
    engine.require_editor(user, &row.workspace_id).await?;
    let secrets = stored_secrets(engine.secrets(), &row.fields).await?;
    let mut fields = row.fields;
    let short: String = fields.name.chars().take(NAME_MAX - 5).collect();
    fields.name = format!("{short} copy");
    let ws = row.workspace_id;
    let repo = repo(ctx);
    let row = save(
        engine.secrets(),
        fields,
        &secrets,
        None,
        |fields| async move { repo.insert(&ws, &user.id, &fields).await },
    )
    .await?;
    own(row)
}

pub async fn delete(ctx: &dyn MessagingCtx, user: &User, wid: &Id, id: &Id) -> Result<()> {
    let engine = ctx.engine();
    let row = stored(ctx, user, wid, id).await?;
    engine.require_editor(user, &row.workspace_id).await?;
    repo(ctx).delete(id).await?;
    if let Some(key) = &row.fields.secret_ref {
        let _ = delete_async(engine.secrets(), key).await;
    }
    Ok(())
}

/// Connect and sign in, without sending anything.
pub async fn test(
    ctx: &dyn MessagingCtx,
    user: &User,
    wid: &Id,
    req: TestConnectionReq,
    person: bool,
) -> Result<TestConnectionResp> {
    let need = || Error::Invalid("pick a connection to test".into());
    match req.kind {
        BrokerKind::Kafka => {
            return ctx
                .kafka_test(user, req.id.as_ref().ok_or_else(need)?)
                .await
        }
        BrokerKind::Sqs => return ctx.aws_test(user, req.id.as_ref().ok_or_else(need)?).await,
        _ => {}
    }
    let engine = ctx.engine();
    let row = match &req.id {
        Some(id) => Some(stored(ctx, user, wid, id).await?),
        None => None,
    };
    let endpoint = match (req.draft, row) {
        (Some(draft), row) => {
            let ws = row.as_ref().map_or(wid, |row| &row.workspace_id);
            engine.require_editor(user, ws).await?;
            let old = match &row {
                Some(row) => {
                    let secrets = current_secrets(engine.secrets(), &row.fields, &draft).await?;
                    Some((&row.fields, secrets))
                }
                None => None,
            };
            let (fields, secrets) = merge(
                draft,
                old.as_ref().map(|(fields, secrets)| (*fields, secrets)),
            )?;
            Endpoint {
                fields,
                password: secrets.password,
                client_key: secrets.client_key,
            }
        }
        (None, Some(row)) => {
            let secrets = stored_secrets(engine.secrets(), &row.fields).await?;
            Endpoint {
                fields: row.fields,
                password: secrets.password,
                client_key: secrets.client_key,
            }
        }
        (None, None) => return Err(need()),
    };
    let started = Instant::now();
    // Signing in changes nothing at the broker, but a forward into a production
    // cluster still wants its target typed.
    let asker = Asker {
        user,
        person,
        confirm: req.confirm_target.as_deref(),
        what: "message connection test",
    };
    let result = open_endpoint(ctx, wid, asker, req.kind, &endpoint).await;
    let latency_ms = started.elapsed().as_millis() as i64;
    match result {
        Ok(sender) => {
            sender.close().await;
            Ok(TestConnectionResp {
                ok: true,
                message: format!("Connected to {} and signed in", req.kind.title()),
                latency_ms,
            })
        }
        Err(Error::Upstream(message)) => Ok(TestConnectionResp {
            ok: false,
            message,
            latency_ms,
        }),
        Err(e) => Err(e),
    }
}

/// The topics or queues of a connection, when its broker can list them. AMQP
/// and STOMP can't.
pub async fn destinations(
    ctx: &dyn MessagingCtx,
    user: &User,
    kind: BrokerKind,
    id: &Id,
    region: Option<&str>,
) -> Result<Destinations> {
    let destinations = match kind {
        BrokerKind::Kafka => ctx.kafka_topics(user, id).await?,
        BrokerKind::Sqs => ctx.sqs_queues(user, id, region).await?,
        _ => {
            return Ok(Destinations {
                listed: false,
                destinations: Vec::new(),
            })
        }
    };
    Ok(Destinations {
        listed: true,
        destinations,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn form(extra: Value) -> UpsertMessageConnectionReq {
        let mut base = json!({"kind": "rabbitmq", "name": "staging", "hosts": "mq.example.com"});
        base.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        serde_json::from_value(base).unwrap()
    }

    #[test]
    fn a_form_becomes_a_row_with_sensible_defaults() {
        let (fields, secrets) = merge(form(json!({"password": "pw"})), None).unwrap();
        assert_eq!((fields.port, fields.has_password), (5672, true));
        assert_eq!(secrets.password, "pw");
        let (fields, _) = merge(form(json!({"tls": true})), None).unwrap();
        assert_eq!(fields.port, 5671);
        let (fields, _) = merge(form(json!({"kind": "activemq"})), None).unwrap();
        assert_eq!(
            (fields.port, fields.flavour.as_deref()),
            (61613, Some("classic"))
        );
    }

    #[test]
    fn what_can_not_work_is_refused() {
        for bad in [
            json!({"name": " "}),
            json!({"kind": "kafka"}),
            json!({"hosts": ""}),
            json!({"port": 0}),
            json!({"kind": "activemq", "flavour": "seven"}),
            json!({"ssh_connection_id": "s", "k8s_route": {
                "cluster_id": "c", "namespace": "mq", "kind": "service", "name": "r", "port": 5672}}),
            json!({"ca_pem": "-----BEGIN PRIVATE KEY-----"}),
            json!({"tls": true, "ca_pem": "nonsense"}),
        ] {
            assert!(merge(form(bad.clone()), None).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_stored_password_stays_with_its_address() {
        let (old, secrets) = merge(form(json!({"password": "pw", "tls": true})), None).unwrap();
        let existing = Some((&old, &secrets));
        let kept = merge(form(json!({"tls": true, "name": "renamed"})), existing).unwrap();
        assert_eq!(kept.1.password, "pw");
        for moved in [
            json!({"tls": true, "hosts": "evil.example.com"}),
            json!({"tls": true, "port": 5000}),
            json!({"tls": false, "port": 5671}),
            json!({"tls": true, "ssh_connection_id": "s"}),
        ] {
            assert!(merge(form(moved.clone()), existing).is_err(), "{moved}");
            let mut again = moved.clone();
            again["password"] = json!("new");
            assert_eq!(merge(form(again), existing).unwrap().1.password, "new");
        }
        let cleared = merge(form(json!({"tls": true, "password": ""})), existing).unwrap();
        assert!(!cleared.0.has_password);
    }
}
