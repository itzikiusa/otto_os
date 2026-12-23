//! Sending over real sockets against small in-process brokers that speak just
//! enough AMQP 0-9-1 and STOMP, plus ignored runs against real ones.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use otto_apiclient::engine::ApiClientCtx;
use otto_core::auth::{BoxFuture, RoleChecker};
use otto_core::domain::{Connection, Environment, User, WorkspaceRole};
use otto_core::event::Event;
use otto_core::secrets::SecretStore;
use otto_core::{Error, Id, Result};
use otto_state::{ApiClientRepo, DbPool};
use serde_json::{json, Map, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use crate::service::{send, Job};
use crate::stomp::Frame;
use crate::types::*;
use crate::{connections, KafkaRecord, MessagingCtx, SendFailure, SharedConnection, SqsMessage};

// ---------------------------------------------------------------------------
// The host
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Keychain(Mutex<HashMap<String, String>>);

impl SecretStore for Keychain {
    fn put(&self, key: &str, value: &str) -> Result<()> {
        self.0.lock().unwrap().insert(key.into(), value.into());
        Ok(())
    }
    fn get(&self, key: &str) -> Result<Option<String>> {
        Ok(self.0.lock().unwrap().get(key).cloned())
    }
    fn delete(&self, key: &str) -> Result<()> {
        self.0.lock().unwrap().remove(key);
        Ok(())
    }
}

#[derive(Clone)]
struct Engine {
    repo: ApiClientRepo,
    secrets: Arc<dyn SecretStore>,
}

#[async_trait]
impl ApiClientCtx for Engine {
    fn clone_arc(&self) -> Arc<dyn ApiClientCtx> {
        Arc::new(self.clone())
    }
    fn repo(&self) -> ApiClientRepo {
        self.repo.clone()
    }
    fn secrets(&self) -> &Arc<dyn SecretStore> {
        &self.secrets
    }
    async fn workspace_settings(&self, _: &Id) -> Option<Value> {
        None
    }
    async fn require_editor(&self, _: &User, _: &Id) -> Result<()> {
        Ok(())
    }
    async fn tunnel_connection(&self, _: &Id, _: &Id) -> std::result::Result<Connection, String> {
        Err("no tunnels here".into())
    }
    fn broadcast(&self, _: Event) {}
    fn park_body(&self, _: &Id, _: &Id, _: Option<String>, _: Vec<u8>) -> Id {
        String::new()
    }
}

struct Everyone;

impl RoleChecker for Everyone {
    fn check<'a>(&'a self, _: &'a User, _: &'a Id, _: WorkspaceRole) -> BoxFuture<'a, Result<()>> {
        Box::pin(async { Ok(()) })
    }
}

struct Host {
    engine: Arc<dyn ApiClientCtx>,
    keychain: Arc<Keychain>,
    pool: DbPool,
    roles: Arc<dyn RoleChecker>,
    produced: Mutex<Vec<(KafkaRecord, bool)>>,
    /// What the next Kafka and SQS sends fail with.
    failure: Mutex<Option<(Error, bool)>>,
    kafka_environment: Environment,
}

impl Host {
    fn fail(&self) -> std::result::Result<(), SendFailure> {
        match self.failure.lock().unwrap().clone() {
            Some((error, certain)) => Err(SendFailure { error, certain }),
            None => Ok(()),
        }
    }
}

fn shared(id: &str, environment: Environment) -> SharedConnection {
    SharedConnection {
        id: id.into(),
        name: format!("{id} name"),
        environment,
        read_only: false,
        summary: String::new(),
        region: None,
    }
}

#[async_trait]
impl MessagingCtx for Host {
    fn engine(&self) -> Arc<dyn ApiClientCtx> {
        self.engine.clone()
    }
    fn pool(&self) -> DbPool {
        self.pool.clone()
    }
    fn roles(&self) -> &Arc<dyn RoleChecker> {
        &self.roles
    }
    fn kafka(&self) -> &dyn otto_brokers::BrokersCtx {
        unreachable!("every Kafka method is replaced below")
    }
    fn aws(&self) -> Arc<dyn otto_aws::AwsCtx> {
        unreachable!("every AWS method is replaced below")
    }
    async fn kafka_clusters(&self, _: &User, _: &Id) -> Result<Vec<SharedConnection>> {
        Ok(vec![shared("kafka", self.kafka_environment)])
    }
    async fn kafka_cluster(&self, _: &User, id: &Id) -> Result<SharedConnection> {
        Ok(shared(id, self.kafka_environment))
    }
    async fn kafka_topics(&self, _: &User, _: &Id) -> Result<Vec<Destination>> {
        Ok(Vec::new())
    }
    async fn kafka_test(&self, _: &User, _: &Id) -> Result<TestConnectionResp> {
        Err(Error::Invalid("unused".into()))
    }
    async fn kafka_produce(
        &self,
        _: &User,
        _: &Id,
        record: KafkaRecord,
        confirmed: bool,
    ) -> std::result::Result<(i32, i64), SendFailure> {
        let mut produced = self.produced.lock().unwrap();
        produced.push((record, confirmed));
        self.fail()?;
        Ok((3, 40 + produced.len() as i64))
    }
    async fn aws_accounts(&self, _: &User) -> Result<Vec<SharedConnection>> {
        Err(Error::Forbidden("no AWS access".into()))
    }
    async fn aws_account(&self, _: &User, id: &Id) -> Result<SharedConnection> {
        Ok(shared(id, Environment::Dev))
    }
    async fn sqs_queues(&self, _: &User, _: &Id, _: Option<&str>) -> Result<Vec<Destination>> {
        Ok(Vec::new())
    }
    async fn aws_test(&self, _: &User, _: &Id) -> Result<TestConnectionResp> {
        Err(Error::Invalid("unused".into()))
    }
    async fn sqs_send(
        &self,
        _: &User,
        _: &Id,
        message: SqsMessage,
    ) -> std::result::Result<String, SendFailure> {
        self.fail()?;
        Ok(format!("id-of-{}", message.body))
    }
}

struct World {
    host: Arc<Host>,
    user: User,
    wid: Id,
}

/// `local`: the workspace lets the API client reach private addresses.
async fn world(local: bool, kafka_environment: Environment) -> World {
    let pool = otto_state::db::test_pool().await;
    let now = chrono::Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, display_name, is_root, created_at) \
         VALUES ('u', 'u', 'h', 'u', 0, ?)",
    )
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO workspaces (id, name, root_path, settings_json, created_at) \
         VALUES ('w', 'w', '/tmp', ?, ?)",
    )
    .bind(json!({"api_client": {"allow_local": local}}).to_string())
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    let keychain = Arc::new(Keychain::default());
    World {
        host: Arc::new(Host {
            engine: Arc::new(Engine {
                repo: ApiClientRepo::new(pool.clone()),
                secrets: keychain.clone(),
            }),
            keychain,
            pool,
            roles: Arc::new(Everyone),
            produced: Mutex::default(),
            failure: Mutex::default(),
            kafka_environment,
        }),
        user: User {
            id: "u".into(),
            username: "u".into(),
            display_name: "u".into(),
            is_root: false,
            disabled: false,
            created_at: chrono::Utc::now(),
        },
        wid: "w".into(),
    }
}

impl World {
    async fn connect(&self, extra: Value) -> MessageConnection {
        let mut form = json!({
            "kind": "rabbitmq", "name": "staging", "hosts": "127.0.0.1",
            "username": "app", "password": PASSWORD
        });
        form.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let form = serde_json::from_value(form).unwrap();
        connections::create(self.host.as_ref(), &self.user, &self.wid, form)
            .await
            .unwrap()
    }

    fn job(&self, message: Value, body: &str) -> Job {
        Job {
            wid: self.wid.clone(),
            user: self.user.clone(),
            settings: serde_json::from_value(message).unwrap(),
            body: body.into(),
            vars: Map::new(),
            env_vars: Map::new(),
            env_blob: BTreeMap::new(),
            secret_keys: Vec::new(),
            environment_id: None,
            agent: false,
            confirmed: false,
            confirm_new_host: false,
            confirm_target: None,
            request_id: None,
            name: Some("created".into()),
            source: Some((json!({"kind": "human"}), None)),
        }
    }

    async fn send(&self, job: Job) -> Result<SendMessageResp> {
        send(self.host.clone(), job).await
    }

    /// Everything the history kept, as text.
    async fn history(&self) -> String {
        let rows: Vec<(String, String, String)> =
            sqlx::query_as("SELECT url, request_json, response_json FROM api_history")
                .fetch_all(&self.host.pool)
                .await
                .unwrap();
        format!("{rows:?}")
    }
}

const PASSWORD: &str = "s3cret-password";

// ---------------------------------------------------------------------------
// A small AMQP 0-9-1 broker
// ---------------------------------------------------------------------------

/// What the broker does with a published message.
#[derive(Clone, Copy)]
enum Act {
    Ack,
    /// No queue: given back, then confirmed, as RabbitMQ does.
    Return,
    Nack,
    /// The exchange does not exist: the channel is closed.
    NoExchange,
    /// The connection is cut without a word.
    Drop,
}

#[derive(Debug, Clone, Default)]
struct Published {
    exchange: String,
    routing_key: String,
    mandatory: bool,
    properties: Vec<u8>,
    body: Vec<u8>,
}

type Log<T> = Arc<Mutex<Vec<T>>>;

async fn rabbit(act: Act) -> (u16, Log<Published>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let log: Log<Published> = Arc::default();
    let seen = log.clone();
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let seen = seen.clone();
            tokio::spawn(async move {
                let _ = rabbit_session(socket, act, seen).await;
            });
        }
    });
    (port, log)
}

fn cat(parts: &[&[u8]]) -> Vec<u8> {
    parts.concat()
}

fn short(text: &str) -> Vec<u8> {
    let mut out = vec![text.len() as u8];
    out.extend(text.as_bytes());
    out
}

fn long(text: &str) -> Vec<u8> {
    let mut out = (text.len() as u32).to_be_bytes().to_vec();
    out.extend(text.as_bytes());
    out
}

fn take_short(data: &mut &[u8]) -> String {
    let (head, rest) = data.split_at(1 + data[0] as usize);
    *data = rest;
    String::from_utf8(head[1..].to_vec()).unwrap()
}

async fn put(io: &mut TcpStream, kind: u8, channel: u16, payload: &[u8]) -> std::io::Result<()> {
    let mut frame = vec![kind];
    frame.extend(channel.to_be_bytes());
    frame.extend((payload.len() as u32).to_be_bytes());
    frame.extend(payload);
    frame.push(0xCE);
    io.write_all(&frame).await
}

async fn method(
    io: &mut TcpStream,
    channel: u16,
    id: (u16, u16),
    args: &[&[u8]],
) -> std::io::Result<()> {
    let mut payload = id.0.to_be_bytes().to_vec();
    payload.extend(id.1.to_be_bytes());
    for arg in args {
        payload.extend(*arg);
    }
    put(io, 1, channel, &payload).await
}

async fn take(io: &mut TcpStream) -> std::io::Result<(u8, u16, Vec<u8>)> {
    let mut head = [0u8; 7];
    io.read_exact(&mut head).await?;
    let size = u32::from_be_bytes([head[3], head[4], head[5], head[6]]) as usize;
    let mut payload = vec![0u8; size + 1];
    io.read_exact(&mut payload).await?;
    payload.pop();
    Ok((head[0], u16::from_be_bytes([head[1], head[2]]), payload))
}

async fn rabbit_session(mut io: TcpStream, act: Act, log: Log<Published>) -> std::io::Result<()> {
    let mut hello = [0u8; 8];
    io.read_exact(&mut hello).await?;
    assert_eq!(&hello[..4], b"AMQP");
    let start = cat(&[&[0, 9], &[0; 4], &long("PLAIN"), &long("en_US")]);
    method(&mut io, 0, (10, 10), &[&start]).await?;
    let mut tag = 0u64;
    loop {
        let (kind, channel, payload) = take(&mut io).await?;
        if kind != 1 {
            continue;
        }
        let id = (
            u16::from_be_bytes([payload[0], payload[1]]),
            u16::from_be_bytes([payload[2], payload[3]]),
        );
        match id {
            (10, 11) => {
                // Sign-in; RabbitMQ just hangs up on a wrong password.
                let login = format!("\0app\0{PASSWORD}");
                if !payload.windows(login.len()).any(|w| w == login.as_bytes()) {
                    return Ok(());
                }
                let tune = cat(&[&10u16.to_be_bytes(), &131_072u32.to_be_bytes(), &[0, 0]]);
                method(&mut io, 0, (10, 30), &[&tune]).await?;
            }
            (10, 40) => method(&mut io, 0, (10, 41), &[&short("")]).await?,
            (10, 50) => return method(&mut io, 0, (10, 51), &[]).await,
            (20, 10) => method(&mut io, channel, (20, 11), &[&long("")]).await?,
            (20, 40) => method(&mut io, channel, (20, 41), &[]).await?,
            (85, 10) => method(&mut io, channel, (85, 11), &[]).await?,
            (60, 40) => {
                tag += 1;
                let mut args = &payload[6..];
                let mut message = Published {
                    exchange: take_short(&mut args),
                    routing_key: take_short(&mut args),
                    mandatory: args[0] & 1 == 1,
                    ..Default::default()
                };
                let (_, _, header) = take(&mut io).await?;
                let size = u64::from_be_bytes(header[4..12].try_into().unwrap()) as usize;
                message.properties = header[12..].to_vec();
                while message.body.len() < size {
                    message.body.extend(take(&mut io).await?.2);
                }
                let names = cat(&[&short(&message.exchange), &short(&message.routing_key)]);
                log.lock().unwrap().push(message.clone());
                let ack = cat(&[&tag.to_be_bytes(), &[0]]);
                match act {
                    Act::Ack => method(&mut io, channel, (60, 80), &[&ack]).await?,
                    Act::Nack => method(&mut io, channel, (60, 120), &[&ack]).await?,
                    Act::Return => {
                        let why = cat(&[&312u16.to_be_bytes(), &short("NO_ROUTE"), &names]);
                        method(&mut io, channel, (60, 50), &[&why]).await?;
                        put(&mut io, 2, channel, &header).await?;
                        if size > 0 {
                            put(&mut io, 3, channel, &message.body).await?;
                        }
                        method(&mut io, channel, (60, 80), &[&ack]).await?;
                    }
                    Act::NoExchange => {
                        let why = cat(&[
                            &404u16.to_be_bytes(),
                            &short("NOT_FOUND - no exchange 'nope'"),
                            &[0, 60, 0, 40],
                        ]);
                        method(&mut io, channel, (20, 40), &[&why]).await?;
                    }
                    Act::Drop => return Ok(()),
                }
            }
            _ => {}
        }
    }
}

fn to_queue(connection: &MessageConnection, extra: Value) -> Value {
    let mut message = json!({
        "target": {"kind": "rabbitmq", "connection_id": connection.id, "routing_key": "orders"}
    });
    message
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    message
}

#[tokio::test]
async fn rabbitmq_confirms_each_copy() {
    let (port, log) = rabbit(Act::Ack).await;
    let w = world(true, Environment::Dev).await;
    let c = w.connect(json!({"port": port})).await;
    let message = to_queue(
        &c,
        json!({
            "count": 3, "correlation_id": "corr-{{$index}}",
            "headers": [{"key": "tenant", "value": "blue"}]
        }),
    );
    let resp = w
        .send(w.job(message, r#"{"n": {{$index}}}"#))
        .await
        .unwrap();
    assert!(resp.ok, "{resp:?}");
    assert_eq!((resp.confirmed, resp.connection.as_str()), (3, "staging"));
    let confirms: Vec<_> = resp.deliveries.iter().map(|d| d.confirm).collect();
    assert_eq!(confirms, [Some(1), Some(2), Some(3)]);

    let got = log.lock().unwrap().clone();
    assert_eq!(got.len(), 3);
    assert_eq!(got[1].body, br#"{"n": 2}"#);
    assert_eq!(
        (got[0].exchange.as_str(), got[0].routing_key.as_str()),
        ("", "orders")
    );
    assert!(got[0].mandatory);
    let properties = String::from_utf8_lossy(&got[2].properties).into_owned();
    for part in ["application/json", "tenant", "blue", "corr-3"] {
        assert!(properties.contains(part), "{part} in {properties:?}");
    }
}

#[tokio::test]
async fn a_message_no_queue_takes_is_not_a_success() {
    let (port, log) = rabbit(Act::Return).await;
    let w = world(true, Environment::Dev).await;
    let c = w.connect(json!({"port": port})).await;
    for body in ["{}", ""] {
        let message = to_queue(&c, json!({"count": 2}));
        let resp = w.send(w.job(message, body)).await.unwrap();
        assert!(!resp.ok);
        assert_eq!(resp.deliveries.len(), 1, "stops at the first");
        assert_eq!(resp.deliveries[0].outcome, Outcome::Returned);
        assert!(resp.problem.unwrap().contains("NO_ROUTE"));
    }
    assert_eq!(log.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn rabbitmq_refusals_and_silence_are_told_apart() {
    for (act, outcome, words) in [
        (Act::Nack, Outcome::Rejected, "nack"),
        (Act::NoExchange, Outcome::Rejected, "no exchange"),
        (Act::Drop, Outcome::Unknown, "may or may not"),
    ] {
        let (port, log) = rabbit(act).await;
        let w = world(true, Environment::Dev).await;
        let c = w.connect(json!({"port": port})).await;
        let resp = w
            .send(w.job(to_queue(&c, json!({"count": 3})), "{}"))
            .await
            .unwrap();
        assert_eq!(resp.deliveries.last().unwrap().outcome, outcome);
        let problem = resp.problem.unwrap();
        assert!(problem.contains(words), "{problem}");
        assert_eq!(log.lock().unwrap().len(), 1, "never sent again");
    }
}

#[tokio::test]
async fn a_refused_sign_in_sends_nothing_and_keeps_the_password() {
    let (port, log) = rabbit(Act::Ack).await;
    let w = world(true, Environment::Dev).await;
    let c = w
        .connect(json!({"port": port, "password": "wrong-password"}))
        .await;
    let err = w
        .send(w.job(to_queue(&c, json!({})), "{}"))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Upstream(_)), "{err}");
    assert!(err.to_string().contains("not sent"), "{err}");
    assert!(!err.to_string().contains("wrong-password"));
    assert!(log.lock().unwrap().is_empty());
    let history = w.history().await;
    assert!(history.contains("not sent"));
    assert!(!history.contains("wrong-password"));
}

// ---------------------------------------------------------------------------
// A small STOMP broker
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum StompAct {
    Receipt,
    Refuse,
    Drop,
}

async fn active(act: StompAct) -> (u16, Log<Frame>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let log: Log<Frame> = Arc::default();
    let seen = log.clone();
    tokio::spawn(async move {
        while let Ok((mut io, _)) = listener.accept().await {
            let seen = seen.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                loop {
                    while let Some((frame, used)) = Frame::decode(&buf).unwrap() {
                        buf.drain(..used);
                        let answer = match frame.command.as_str() {
                            "CONNECT" if frame.header("passcode") == Some(PASSWORD) => {
                                Frame::new("CONNECTED").with("version", "1.2")
                            }
                            "CONNECT" => Frame::new("ERROR").with("message", "bad login"),
                            "SEND" => {
                                let receipt = frame.header("receipt").unwrap().to_string();
                                seen.lock().unwrap().push(frame);
                                match act {
                                    StompAct::Receipt => {
                                        Frame::new("RECEIPT").with("receipt-id", receipt)
                                    }
                                    StompAct::Refuse => {
                                        Frame::new("ERROR").with("message", "not authorized")
                                    }
                                    StompAct::Drop => return,
                                }
                            }
                            _ => return,
                        };
                        let last = answer.command == "ERROR";
                        if io.write_all(&answer.encode()).await.is_err() || last {
                            return;
                        }
                    }
                    let mut chunk = [0u8; 1024];
                    match io.read(&mut chunk).await {
                        Ok(n) if n > 0 => buf.extend(&chunk[..n]),
                        _ => return,
                    }
                }
            });
        }
    });
    (port, log)
}

fn to_active(connection: &MessageConnection, extra: Value) -> Value {
    let mut message = json!({
        "target": {"kind": "activemq", "connection_id": connection.id, "destination": "orders"},
        "body_format": "text"
    });
    message
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    message
}

#[tokio::test]
async fn activemq_gives_a_receipt_for_each_copy() {
    let (port, log) = active(StompAct::Receipt).await;
    let w = world(true, Environment::Dev).await;
    let c = w.connect(json!({"kind": "activemq", "port": port})).await;
    let resp = w
        .send(w.job(to_active(&c, json!({"count": 2})), "hello {{$index}}"))
        .await
        .unwrap();
    assert!(resp.ok, "{resp:?}");
    assert_eq!(resp.deliveries[1].receipt.as_deref(), Some("otto-2"));
    let bytes = to_active(&c, json!({"jms_type": "bytes", "body_format": "base64"}));
    assert!(w.send(w.job(bytes, "AAE=")).await.unwrap().ok);

    let got = log.lock().unwrap().clone();
    assert_eq!(got[1].body, b"hello 2");
    assert_eq!(got[1].header("destination"), Some("/queue/orders"));
    assert_eq!(got[1].header("content-length"), None, "a TextMessage");
    assert_eq!(got[2].body, [0, 1]);
    assert_eq!(got[2].header("content-length"), Some("2"), "a BytesMessage");
}

#[tokio::test]
async fn activemq_refusals_and_silence_are_told_apart() {
    for (act, outcome, words) in [
        (StompAct::Refuse, Outcome::Rejected, "not authorized"),
        (StompAct::Drop, Outcome::Unknown, "may or may not"),
    ] {
        let (port, log) = active(act).await;
        let w = world(true, Environment::Dev).await;
        let c = w
            .connect(json!({"kind": "activemq", "flavour": "artemis", "port": port}))
            .await;
        let resp = w
            .send(w.job(to_active(&c, json!({"count": 3})), "x"))
            .await
            .unwrap();
        assert_eq!(resp.deliveries.last().unwrap().outcome, outcome);
        let problem = resp.problem.unwrap();
        assert!(problem.contains(words), "{problem}");
        let sent = log.lock().unwrap().clone();
        assert_eq!(sent.len(), 1, "never sent again");
        assert_eq!(sent[0].header("destination-type"), Some("ANYCAST"));
    }
}

// ---------------------------------------------------------------------------
// Rules that hold for every broker
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_private_address_needs_the_workspace_to_allow_it() {
    let (port, log) = rabbit(Act::Ack).await;
    let w = world(false, Environment::Dev).await;
    let c = w.connect(json!({"port": port})).await;
    let err = w
        .send(w.job(to_queue(&c, json!({})), "{}"))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Upstream(_)), "{err}");
    assert!(log.lock().unwrap().is_empty());
}

#[tokio::test]
async fn production_asks_a_person_and_refuses_an_agent() {
    let (port, log) = rabbit(Act::Ack).await;
    let w = world(true, Environment::Dev).await;
    let c = w
        .connect(json!({"port": port, "environment": "prod", "name": "live"}))
        .await;
    let message = to_queue(&c, json!({"count": 2}));

    let err = w.send(w.job(message.clone(), "{}")).await.unwrap_err();
    let text = err.to_string();
    assert!(matches!(err, Error::Conflict(_)), "{text}");
    for fact in ["needs_confirm=production", "2 messages", "orders", "'live'"] {
        assert!(text.contains(fact), "{text}");
    }
    // An agent can't confirm, whatever it sends.
    let mut job = w.job(message.clone(), "{}");
    (job.agent, job.confirmed) = (true, true);
    assert!(matches!(w.send(job).await, Err(Error::Forbidden(_))));
    assert!(log.lock().unwrap().is_empty());

    let mut job = w.job(message, "{}");
    job.confirmed = true;
    assert!(w.send(job).await.unwrap().ok);
    assert_eq!(log.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn secrets_stay_in_the_keychain() {
    let (port, _) = rabbit(Act::Ack).await;
    let w = world(true, Environment::Dev).await;
    let c = w.connect(json!({"port": port})).await;
    let row: String = sqlx::query_scalar(
        "SELECT hosts || username || coalesce(secret_ref, '') FROM message_connections",
    )
    .fetch_one(&w.host.pool)
    .await
    .unwrap();
    assert!(!row.contains(PASSWORD));
    let listed = connections::list(w.host.as_ref(), &w.user, &w.wid)
        .await
        .unwrap();
    assert!(!serde_json::to_string(&listed).unwrap().contains(PASSWORD));
    // Kafka and the RabbitMQ connection are there; AWS says why it is not.
    assert_eq!(listed.connections.len(), 2);
    assert_eq!(listed.problems[0].kind, BrokerKind::Sqs);

    // A variable from the Keychain goes to a new connection only on a
    // person's word, and never into the history.
    let job = |agent: bool, ok: bool| {
        let mut job = w.job(to_queue(&c, json!({})), r#"{"token": "{{token}}"}"#);
        job.vars.insert("token".into(), json!("abcd-token-value"));
        job.env_vars = job.vars.clone();
        job.env_blob
            .insert("token".into(), "abcd-token-value".into());
        job.secret_keys = vec!["token".into()];
        (job.agent, job.confirm_new_host) = (agent, ok);
        job
    };
    let err = w.send(job(false, false)).await.unwrap_err();
    assert!(err.to_string().contains("needs_confirm=new_host"), "{err}");
    assert!(matches!(
        w.send(job(true, true)).await,
        Err(Error::Forbidden(_))
    ));
    assert!(w.send(job(false, true)).await.unwrap().ok);
    let history = w.history().await;
    assert!(history.contains("{{token}}"));
    assert!(!history.contains("abcd-token-value"));

    let copy = connections::duplicate(w.host.as_ref(), &w.user, &w.wid, &c.id)
        .await
        .unwrap();
    assert_eq!(w.host.keychain.0.lock().unwrap().len(), 2);
    connections::delete(w.host.as_ref(), &w.user, &w.wid, &copy.id)
        .await
        .unwrap();
    let left: Vec<String> = w
        .host
        .keychain
        .0
        .lock()
        .unwrap()
        .values()
        .cloned()
        .collect();
    assert_eq!(left.len(), 1, "a copy has its own secret");
    assert!(left[0].contains(PASSWORD));
}

/// An archive carries the connection without its Keychain item.
#[tokio::test]
async fn a_restored_connection_asks_for_its_password() {
    let (port, log) = rabbit(Act::Ack).await;
    let w = world(true, Environment::Dev).await;
    let c = w.connect(json!({"port": port})).await;
    sqlx::query("UPDATE message_connections SET secret_ref = NULL")
        .execute(&w.host.pool)
        .await
        .unwrap();
    let message = to_queue(&c, json!({}));
    let err = w.send(w.job(message.clone(), "{}")).await.unwrap_err();
    let text = err.to_string();
    assert!(
        text.contains("the password of 'staging' is not in this"),
        "{text}"
    );
    assert!(text.contains("enter it again"), "{text}");
    assert!(log.lock().unwrap().is_empty());

    let form = json!({
        "kind": "rabbitmq", "name": "staging", "hosts": "127.0.0.1", "port": port,
        "username": "app", "password": PASSWORD
    });
    let form = serde_json::from_value(form).unwrap();
    connections::update(w.host.as_ref(), &w.user, &w.wid, &c.id, form)
        .await
        .unwrap();
    assert!(w.send(w.job(message, "{}")).await.unwrap().ok);
}

#[tokio::test]
async fn a_test_signs_in_and_sends_nothing() {
    let (port, log) = rabbit(Act::Ack).await;
    let w = world(true, Environment::Dev).await;
    let c = w.connect(json!({"port": port})).await;
    for (draft, ok) in [
        (Value::Null, true),
        (
            json!({"kind": "rabbitmq", "name": "x", "hosts": "127.0.0.1", "port": port,
                   "username": "app"}),
            true,
        ),
        (
            json!({"kind": "rabbitmq", "name": "x", "hosts": "127.0.0.1", "port": port,
                   "username": "app", "password": "nope"}),
            false,
        ),
    ] {
        let req = json!({"kind": "rabbitmq", "id": c.id, "draft": draft});
        let req = serde_json::from_value(req).unwrap();
        let resp = connections::test(w.host.as_ref(), &w.user, &w.wid, req, true)
            .await
            .unwrap();
        assert_eq!(resp.ok, ok, "{}", resp.message);
    }
    assert!(log.lock().unwrap().is_empty());
}

#[tokio::test]
async fn kafka_and_sqs_go_through_their_own_pages() {
    let w = world(false, Environment::Prod).await;
    let kafka = json!({
        "target": {"kind": "kafka", "cluster_id": "kafka", "topic": "orders"},
        "key": "k1", "partition": "3", "count": 2
    });
    assert!(matches!(
        w.send(w.job(kafka.clone(), "{}")).await,
        Err(Error::Conflict(_))
    ));
    let mut job = w.job(kafka.clone(), "{}");
    job.confirmed = true;
    let resp = w.send(job).await.unwrap();
    assert_eq!(
        (resp.deliveries[1].partition, resp.deliveries[1].offset),
        (Some(3), Some(42))
    );
    {
        let produced = w.host.produced.lock().unwrap();
        assert_eq!(produced.len(), 2);
        assert_eq!(produced[0].0.partition, Some(3));
        assert_eq!(produced[0].0.key.as_deref(), Some("k1"));
        assert!(
            produced[0].1,
            "the person's word reaches the cluster's guard"
        );
    }

    // No answer from the brokers: said so, and not tried again.
    *w.host.failure.lock().unwrap() = Some((Error::Upstream("timed out".into()), false));
    let mut job = w.job(kafka, "{}");
    job.confirmed = true;
    let resp = w.send(job).await.unwrap();
    assert_eq!(resp.deliveries[0].outcome, Outcome::Unknown);
    assert_eq!(w.host.produced.lock().unwrap().len(), 3);

    let sqs = json!({
        "target": {"kind": "sqs", "account_id": "aws", "queue_url": "https://sqs/1/jobs"},
        "body_format": "text"
    });
    *w.host.failure.lock().unwrap() = Some((Error::Invalid("no such queue".into()), true));
    let resp = w.send(w.job(sqs.clone(), "hi")).await.unwrap();
    assert_eq!(resp.deliveries[0].outcome, Outcome::Rejected);
    assert_eq!(resp.problem.as_deref(), Some("no such queue"));
    *w.host.failure.lock().unwrap() = None;
    let resp = w.send(w.job(sqs, "hi")).await.unwrap();
    assert_eq!(resp.deliveries[0].message_id.as_deref(), Some("id-of-hi"));
}

// ---------------------------------------------------------------------------
// Real brokers: `cargo test -p otto-messaging -- --ignored` with
// OTTO_TEST_RABBITMQ / OTTO_TEST_ACTIVEMQ set to
// `host:port,user,password,queue` (the queue must exist on RabbitMQ).
// ---------------------------------------------------------------------------

/// The connection fields and the queue of the broker `var` names.
fn real(var: &str) -> (Value, String) {
    let text = std::env::var(var).unwrap_or_else(|_| panic!("set {var}"));
    let parts: Vec<&str> = text.splitn(4, ',').collect();
    let [host, user, password, queue] = parts[..] else {
        panic!("{var} is host:port,user,password,queue");
    };
    (
        json!({"hosts": host, "username": user, "password": password}),
        queue.to_string(),
    )
}

#[tokio::test]
#[ignore = "needs a RabbitMQ broker (OTTO_TEST_RABBITMQ)"]
async fn a_real_rabbitmq_confirms_and_returns() {
    let (form, queue) = real("OTTO_TEST_RABBITMQ");
    let w = world(true, Environment::Dev).await;
    let c = w.connect(form).await;
    let to = |key: &str| {
        json!({
            "target": {"kind": "rabbitmq", "connection_id": c.id, "routing_key": key},
            "count": 2, "headers": [{"key": "from", "value": "test"}]
        })
    };
    let resp = w.send(w.job(to(&queue), r#"{"n": {{$index}}}"#)).await;
    assert!(resp.unwrap().ok);
    let resp = w.send(w.job(to("otto-no-such-queue"), "{}")).await.unwrap();
    assert_eq!(resp.deliveries[0].outcome, Outcome::Returned);
}

#[tokio::test]
#[ignore = "needs an ActiveMQ broker (OTTO_TEST_ACTIVEMQ, STOMP port)"]
async fn a_real_activemq_gives_receipts() {
    let (mut form, queue) = real("OTTO_TEST_ACTIVEMQ");
    form["kind"] = json!("activemq");
    let artemis = std::env::var("OTTO_TEST_ACTIVEMQ_ARTEMIS").is_ok();
    form["flavour"] = json!(if artemis { "artemis" } else { "classic" });
    let w = world(true, Environment::Dev).await;
    let c = w.connect(form).await;
    for jms_type in ["text", "bytes"] {
        let message = json!({
            "target": {"kind": "activemq", "connection_id": c.id, "destination": queue},
            "count": 2, "jms_type": jms_type
        });
        let resp = w.send(w.job(message, r#"{"n": {{$index}}}"#)).await;
        assert!(resp.unwrap().ok);
    }
}
