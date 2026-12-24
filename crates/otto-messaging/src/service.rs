//! Sending a message: the same steps whether the page, an agent's saved execute
//! or an automation asks for it.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use otto_apiclient::engine::{
    collect_secrets, find_unbound_secret, record_history, EngineError, EngineResult, MessageSend,
    MessageSent,
};
use otto_apiclient::secrets::{mask_kv_rows, scrub_json, scrub_str};
use otto_core::api::{ApiResponse, StartApiAutomationRunReq, TraceStep};
use otto_core::auth::{request_credential, with_request_credential, RequestCredential};
use otto_core::domain::{ApiAutomation, ApiRequest, User};
use otto_core::{Error, Id, Result};
use otto_state::{NewApiHistory, UsersRepo};
use serde_json::{json, Map, Value};

use crate::dial::Asker;
use crate::resolve::{self, Outgoing};
use crate::shared::{KafkaSender, SqsSender};
use crate::types::*;
use crate::{connections, MessagingCtx, Sender};

/// The most bytes all copies of one send may have together.
const TOTAL_MAX: usize = 32 * 1024 * 1024;

/// One send, with everything its asker resolved.
pub struct Job {
    pub wid: Id,
    pub user: User,
    pub settings: MessageSettings,
    pub body: String,
    /// The effective variables, Keychain values included.
    pub vars: Map<String, Value>,
    /// The environment's own, which decide where its secrets may go.
    pub env_vars: Map<String, Value>,
    pub env_blob: BTreeMap<String, String>,
    pub secret_keys: Vec<String>,
    pub environment_id: Option<Id>,
    /// An agent asks: the confirmations below must be empty.
    pub agent: bool,
    pub confirmed: bool,
    pub confirm_new_host: bool,
    pub confirm_target: Option<String>,
    pub request_id: Option<Id>,
    pub name: Option<String>,
    /// Who sends it, for history; `None` records nothing.
    pub source: Option<(Value, Option<Id>)>,
}

/// Says "stop after this copy" when the asker went away.
struct StopOnDrop(Arc<AtomicBool>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// Send every copy, one after the other. An error means nothing was sent;
/// whatever happened after the first hand-over is in the answer.
pub async fn send(ctx: Arc<dyn MessagingCtx>, job: Job) -> Result<SendMessageResp> {
    resolve::check(&job.settings)?;
    let connection =
        connections::sendable(ctx.as_ref(), &job.user, &job.wid, &job.settings.target).await?;
    let copies = prepare(&job)?;
    check_secrets(ctx.as_ref(), &job, &connection).await?;
    let (_, secrets) = collect_secrets(&job.env_blob, &job.secret_keys, &Value::Null);
    let destination = scrub_str(&destinations(&copies), &secrets);
    if connection.asks() && !(job.confirmed && !job.agent) {
        return Err(ask(&connection, &destination, copies.len(), job.agent));
    }

    // From here on a caller that goes away must not lose what was sent: the
    // work runs on its own, finishes the copy it is at and writes the history.
    let stop = Arc::new(AtomicBool::new(false));
    let guard = StopOnDrop(stop.clone());
    let credential = if job.agent {
        RequestCredential {
            agent: true,
            ..request_credential()
        }
    } else {
        // An automation a person started runs outside any request; the
        // connection was confirmed above, by them.
        RequestCredential::default()
    };
    let work = run(ctx, job, connection, destination, copies, secrets, stop);
    let result = tokio::spawn(with_request_credential(credential, work))
        .await
        .map_err(|e| Error::Internal(format!("message send task: {e}")))?;
    drop(guard);
    result
}

/// All copies, checked before the first one leaves.
fn prepare(job: &Job) -> Result<Vec<Outgoing>> {
    let mut copies = Vec::new();
    let mut total = 0usize;
    for index in 1..=job.settings.count {
        let copy = resolve::resolve(&job.settings, &job.body, &job.vars, index)?;
        total += copy.body.len();
        if total > TOTAL_MAX {
            return Err(Error::Invalid(format!(
                "the {} copies are more than {} MB together",
                job.settings.count,
                TOTAL_MAX / 1024 / 1024
            )));
        }
        copies.push(copy);
    }
    Ok(copies)
}

/// The places the copies go; `{{$index}}` can make them differ.
fn destinations(copies: &[Outgoing]) -> String {
    let mut seen = BTreeSet::new();
    let names: Vec<String> = copies
        .iter()
        .map(|c| c.settings.target.destination())
        .filter(|name| seen.insert(name.clone()))
        .collect();
    match names.as_slice() {
        [first, second, _, ..] => format!("{first}, {second} and {} more", names.len() - 2),
        few => few.join(", "),
    }
}

fn copies_text(count: usize) -> String {
    if count == 1 {
        "1 message".into()
    } else {
        format!("{count} messages")
    }
}

/// A production connection asks a person, and refuses an agent.
fn ask(connection: &MessageConnection, destination: &str, count: usize, agent: bool) -> Error {
    let what = if connection.environment.is_production() {
        "production"
    } else {
        "read-only"
    };
    let kind = connection.kind.title();
    let name = &connection.name;
    if agent {
        return Error::Forbidden(format!(
            "'{name}' is a {what} {kind} connection: only a person can send to it, from the API page"
        ));
    }
    Error::Conflict(format!(
        "needs_confirm=production: {} to '{destination}' on the {what} {kind} connection '{name}'; \
         re-send with confirm:true",
        copies_text(count)
    ))
}

/// A stored secret goes only to connections a saved message of this workspace
/// already uses, by the rule HTTP requests follow for hosts.
async fn check_secrets(
    ctx: &dyn MessagingCtx,
    job: &Job,
    connection: &MessageConnection,
) -> Result<()> {
    if job.confirm_new_host && !job.agent {
        return Ok(());
    }
    let engine = ctx.engine();
    let repo = engine.repo_for(&job.user.id).await?;
    let probe = resolve::as_request(&job.settings, &job.body)?;
    let unbound = find_unbound_secret(
        &repo,
        Some(engine.secrets()),
        &job.wid,
        &probe,
        &job.vars,
        &job.env_vars,
        &job.env_blob,
        &job.secret_keys,
        None,
    )
    .await?;
    if unbound.is_none() {
        return Ok(());
    }
    let kind = connection.kind.title();
    let name = &connection.name;
    if job.agent {
        return Err(Error::Forbidden(format!(
            "a stored secret would go to the {kind} connection '{name}', which no saved message \
             uses yet; a person has to send it once from the API page"
        )));
    }
    Err(Error::Conflict(format!(
        "needs_confirm=new_host: a stored secret would go to the {kind} connection '{name}', which \
         no saved message uses yet; re-send with confirm_new_host:true"
    )))
}

async fn open(
    ctx: &Arc<dyn MessagingCtx>,
    job: &Job,
    connection: &MessageConnection,
    destination: &str,
) -> Result<Box<dyn Sender>> {
    match connection.kind {
        BrokerKind::Kafka => Ok(Box::new(KafkaSender {
            ctx: ctx.clone(),
            user: job.user.clone(),
            confirmed: job.confirmed && !job.agent,
        })),
        BrokerKind::Sqs => Ok(Box::new(SqsSender {
            ctx: ctx.clone(),
            user: job.user.clone(),
        })),
        kind => {
            let what = format!("{} message to {destination}", kind.title());
            let asker = Asker {
                user: &job.user,
                person: !job.agent,
                confirm: job.confirm_target.as_deref(),
                what: &what,
            };
            connections::open(ctx.as_ref(), &job.wid, asker, kind, &connection.id).await
        }
    }
}

async fn run(
    ctx: Arc<dyn MessagingCtx>,
    job: Job,
    connection: MessageConnection,
    destination: String,
    copies: Vec<Outgoing>,
    secrets: Vec<String>,
    stop: Arc<AtomicBool>,
) -> Result<SendMessageResp> {
    let started = Instant::now();
    let mut sender = match open(&ctx, &job, &connection, &destination).await {
        Ok(sender) => sender,
        Err(Error::Upstream(e)) => {
            let error = format!("not sent: {}", scrub_str(&e, &secrets));
            let url = address(&connection, &destination);
            let response = json!({ "error": error });
            history(&ctx, &job, &connection, &secrets, url, None, response).await;
            return Err(Error::Upstream(error));
        }
        Err(e) => return Err(e),
    };
    let deliveries = deliver_all(sender.as_mut(), &copies, &stop).await;
    sender.close().await;

    let confirmed = deliveries
        .iter()
        .filter(|d| d.outcome == Outcome::Confirmed)
        .count() as u32;
    let mut resp = SendMessageResp {
        ok: confirmed == job.settings.count,
        kind: connection.kind,
        connection_id: connection.id.clone(),
        connection: connection.name.clone(),
        environment: connection.environment,
        destination,
        count: job.settings.count,
        confirmed,
        deliveries,
        problem: None,
        duration_ms: started.elapsed().as_millis() as i64,
        history_id: None,
    };
    for delivery in &mut resp.deliveries {
        if let Some(detail) = &mut delivery.detail {
            *detail = scrub_str(detail, &secrets);
        }
    }
    resp.problem = problem(&resp);
    let response = as_response(&resp);
    let status = Some(i64::from(response.status));
    let url = address(&connection, &resp.destination);
    let stored = serde_json::to_value(&response).unwrap_or(Value::Null);
    resp.history_id = history(&ctx, &job, &connection, &secrets, url, status, stored).await;
    Ok(resp)
}

/// One copy at a time, so what is known about each stays its own. Stops at the
/// first that is not confirmed: the next would only meet the same wall, or
/// blur an unknown outcome further.
async fn deliver_all(
    sender: &mut dyn Sender,
    copies: &[Outgoing],
    stop: &AtomicBool,
) -> Vec<Delivery> {
    let mut deliveries = Vec::with_capacity(copies.len());
    for copy in copies {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let started = Instant::now();
        let mut delivery = sender.deliver(copy).await;
        delivery.index = copy.index;
        delivery.duration_ms = started.elapsed().as_millis() as i64;
        let go_on = delivery.outcome == Outcome::Confirmed;
        deliveries.push(delivery);
        if !go_on {
            break;
        }
    }
    deliveries
}

/// Why this send is not a success, in one sentence.
fn problem(resp: &SendMessageResp) -> Option<String> {
    if resp.ok {
        return None;
    }
    let last = resp
        .deliveries
        .last()
        .filter(|d| d.outcome != Outcome::Confirmed);
    let why = match last {
        Some(d) => d
            .detail
            .clone()
            .unwrap_or_else(|| "the broker did not confirm it".into()),
        None => "sending was canceled".into(),
    };
    Some(if resp.count == 1 {
        why
    } else {
        format!("{} of {} confirmed. {why}", resp.confirmed, resp.count)
    })
}

/// `rabbitmq://staging/orders`: the connection's name, for people.
fn address(connection: &MessageConnection, destination: &str) -> String {
    format!(
        "{}://{}/{destination}",
        connection.kind.as_str(),
        connection.name
    )
}

/// The answer in the shape of an HTTP response, so assertions, extractions and
/// history read it like any other: 200 when every copy was confirmed, else 502.
pub fn as_response(resp: &SendMessageResp) -> ApiResponse {
    let body = serde_json::to_string_pretty(resp).unwrap_or_default();
    ApiResponse {
        status: if resp.ok { 200 } else { 502 },
        status_text: if resp.ok {
            "Confirmed"
        } else {
            "Not confirmed"
        }
        .into(),
        headers: json!([]),
        size_bytes: body.len() as i64,
        body,
        body_base64: String::new(),
        body_id: None,
        truncated: false,
        too_large: false,
        duration_ms: resp.duration_ms,
        content_type: Some("application/json".into()),
        trace: resp
            .deliveries
            .iter()
            .map(|d| TraceStep {
                label: format!("Copy {}", d.index),
                detail: d.detail.clone().unwrap_or_else(|| "confirmed".into()),
                ms: Some(d.duration_ms),
                level: if d.outcome == Outcome::Confirmed {
                    "success"
                } else {
                    "error"
                }
                .into(),
            })
            .collect(),
    }
}

/// The message as it was written: `{{variables}}` stay names and stored values
/// are taken out, as for HTTP requests.
fn snapshot(job: &Job, connection: &MessageConnection, secrets: &[String]) -> Value {
    let mut message = serde_json::to_value(&job.settings).unwrap_or(Value::Null);
    if let Some(message) = message.as_object_mut() {
        if let Some(headers) = message.get("headers").map(mask_kv_rows) {
            message.insert("headers".into(), headers);
        }
        message.insert("connection_name".into(), json!(connection.name));
    }
    let mut out = json!({
        "name": job.name,
        "method": connection.kind.as_str().to_ascii_uppercase(),
        "url": job.settings.target.url(),
        "headers": [],
        "query": [],
        "body_mode": "raw",
        "body": job.body,
        "auth": {"type": "none"},
        "environment_id": job.environment_id,
        "transport": "message",
        "message": message,
    });
    scrub_json(&mut out, secrets);
    out
}

async fn history(
    ctx: &Arc<dyn MessagingCtx>,
    job: &Job,
    connection: &MessageConnection,
    secrets: &[String],
    url: String,
    status: Option<i64>,
    response: Value,
) -> Option<Id> {
    let (source, session_id) = job.source.clone()?;
    let engine = ctx.engine();
    let entry = NewApiHistory {
        workspace_id: job.wid.clone(),
        method: connection.kind.as_str().to_ascii_uppercase(),
        url,
        status,
        duration_ms: response.get("duration_ms").and_then(Value::as_i64),
        request: snapshot(job, connection, secrets),
        response,
    };
    record_history(
        engine.as_ref(),
        &engine.repo(),
        entry,
        &source,
        session_id,
        job.request_id.clone(),
    )
    .await
}

/// The settings a saved message stores.
pub fn saved_settings(request: &ApiRequest) -> Result<MessageSettings> {
    let message = request
        .extras
        .as_ref()
        .and_then(|extras| extras.get("message"))
        .ok_or_else(|| Error::Invalid(format!("'{}' is not a message", request.name)))?;
    serde_json::from_value(message.clone()).map_err(|e| {
        Error::Invalid(format!(
            "the message settings of '{}' can't be read: {e}",
            request.name
        ))
    })
}

/// [`send`] for a saved request, as the API-client engine asks for it.
pub async fn send_saved(
    ctx: Arc<dyn MessagingCtx>,
    message: MessageSend<'_>,
) -> EngineResult<MessageSent> {
    let settings = saved_settings(message.request)?;
    let user = UsersRepo::new(ctx.pool()).get(message.actor).await?;
    let confirmed = !message.agent && message.confirmed.contains(settings.target.connection_id());
    let resp = send(
        ctx,
        Job {
            wid: message.wid.clone(),
            user,
            settings,
            body: message.request.body.clone(),
            vars: message.vars.clone(),
            env_vars: message.env_vars.clone(),
            env_blob: message.env_blob.clone(),
            secret_keys: message.secret_keys.to_vec(),
            environment_id: message.environment_id.cloned(),
            agent: message.agent,
            confirmed,
            confirm_new_host: message.confirm_new_host && !message.agent,
            // Typed on the page only.
            confirm_target: None,
            request_id: Some(message.request.id.clone()),
            name: Some(message.request.name.clone()),
            source: message.source,
        },
    )
    .await
    .map_err(EngineError::from)?;
    Ok(MessageSent {
        response: as_response(&resp),
        target: format!(
            "{}://{}/{}",
            resp.kind.as_str(),
            resp.connection,
            resp.destination
        ),
        failure: resp.problem.clone(),
        history_id: resp.history_id,
    })
}

/// A run a person starts asks about its messages to production connections
/// before the first step (409 `needs_confirm=message`). In a run an agent
/// starts, such a step refuses itself.
pub async fn ask_before_run(
    ctx: &dyn MessagingCtx,
    user: &User,
    automation: &ApiAutomation,
    options: &StartApiAutomationRunReq,
) -> Result<()> {
    let steps = automation
        .steps
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let ids: BTreeSet<Id> = steps
        .iter()
        .filter_map(|step| step.get("request_id")?.as_str())
        .map(str::to_string)
        .collect();
    let api = ctx.engine().repo_for(&user.id).await?;
    let mut requests = Vec::new();
    for id in &ids {
        // A missing or foreign request is told by the start itself.
        if let Ok(request) = api.get_request(id).await {
            if api.reaches(&request.workspace_id, &automation.workspace_id) {
                requests.push(request);
            }
        }
    }
    let wid = &automation.workspace_id;
    let open = unconfirmed(ctx, user, wid, &requests, &options.confirm_messages).await;
    if open.is_empty() {
        return Ok(());
    }
    let names: Vec<String> = open
        .iter()
        .map(|c| format!("'{}' ({}, {})", c.name, c.kind.title(), c.id))
        .collect();
    Err(Error::Conflict(format!(
        "needs_confirm=message: this automation delivers messages to {}; re-send with their ids \
         in confirm_messages",
        names.join(", ")
    )))
}

/// The guarded connections `requests` deliver to that are not in `confirmed`. A
/// message whose connection can't be used is left to fail at its own step.
async fn unconfirmed(
    ctx: &dyn MessagingCtx,
    user: &User,
    wid: &Id,
    requests: &[ApiRequest],
    confirmed: &[Id],
) -> Vec<MessageConnection> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for request in requests
        .iter()
        .filter(|r| otto_apiclient::engine::is_message(r))
    {
        let Ok(settings) = saved_settings(request) else {
            continue;
        };
        let id = settings.target.connection_id();
        if confirmed.contains(id) || !seen.insert(id.clone()) {
            continue;
        }
        if let Ok(connection) = connections::sendable(ctx, user, wid, &settings.target).await {
            if connection.asks() {
                out.push(connection);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use otto_core::domain::Environment;

    /// Answers with what it was given, and counts.
    struct Scripted(Vec<Outcome>, usize);

    #[async_trait]
    impl Sender for Scripted {
        async fn deliver(&mut self, _: &Outgoing) -> Delivery {
            let outcome = self.0[self.1];
            self.1 += 1;
            Delivery::with(outcome, "because")
        }
        async fn close(self: Box<Self>) {}
    }

    fn copies(count: u32) -> Vec<Outgoing> {
        let settings: MessageSettings = serde_json::from_value(json!({
            "target": {"kind": "rabbitmq", "connection_id": "c", "routing_key": "q{{$index}}"},
            "count": count
        }))
        .unwrap();
        (1..=count)
            .map(|i| resolve::resolve(&settings, "{}", &Map::new(), i).unwrap())
            .collect()
    }

    fn connection(environment: Environment, read_only: bool) -> MessageConnection {
        MessageConnection {
            kind: BrokerKind::Kafka,
            id: "k".into(),
            name: "orders".into(),
            environment,
            read_only,
            summary: String::new(),
            region: None,
            settings: None,
        }
    }

    #[tokio::test]
    async fn an_unknown_outcome_is_not_tried_again() {
        let go = AtomicBool::new(false);
        for end in [Outcome::Unknown, Outcome::Returned, Outcome::Rejected] {
            let mut sender = Scripted(vec![Outcome::Confirmed, end, Outcome::Confirmed], 0);
            let done = deliver_all(&mut sender, &copies(3), &go).await;
            assert_eq!(sender.1, 2, "stops after {end:?}");
            assert_eq!(done[1].outcome, end);
            assert_eq!((done[0].index, done[1].index), (1, 2));
        }
    }

    #[tokio::test]
    async fn a_canceled_send_stops_before_the_next_copy() {
        let mut sender = Scripted(vec![Outcome::Confirmed], 0);
        let done = deliver_all(&mut sender, &copies(1), &AtomicBool::new(true)).await;
        assert!(done.is_empty());
        assert_eq!(sender.1, 0);
    }

    #[test]
    fn a_production_connection_asks_with_its_facts() {
        let prod = connection(Environment::Prod, false);
        assert!(prod.asks());
        assert!(connection(Environment::Dev, true).asks());
        assert!(!connection(Environment::Dev, false).asks());
        let text = ask(&prod, "created", 3, false).to_string();
        for fact in [
            "needs_confirm=production",
            "3 messages",
            "created",
            "'orders'",
        ] {
            assert!(text.contains(fact), "{text}");
        }
        assert!(matches!(
            ask(&prod, "created", 1, true),
            Error::Forbidden(_)
        ));
    }

    #[test]
    fn many_destinations_are_not_shown_as_one() {
        assert_eq!(destinations(&copies(1)), "q1");
        assert_eq!(destinations(&copies(2)), "q1, q2");
        assert_eq!(destinations(&copies(5)), "q1, q2 and 3 more");
    }

    #[test]
    fn a_partial_send_says_how_far_it_got() {
        let mut resp = SendMessageResp {
            ok: false,
            kind: BrokerKind::Kafka,
            connection_id: "k".into(),
            connection: "orders".into(),
            environment: Environment::Dev,
            destination: "t".into(),
            count: 3,
            confirmed: 1,
            deliveries: vec![
                Delivery::new(Outcome::Confirmed),
                Delivery::with(Outcome::Unknown, "no answer"),
            ],
            problem: None,
            duration_ms: 1,
            history_id: None,
        };
        assert_eq!(problem(&resp).unwrap(), "1 of 3 confirmed. no answer");
        assert_eq!(as_response(&resp).status, 502);
        resp.deliveries.pop();
        assert!(problem(&resp).unwrap().contains("canceled"));
        resp.ok = true;
        assert_eq!(problem(&resp), None);
        assert_eq!(as_response(&resp).status, 200);
    }
}
