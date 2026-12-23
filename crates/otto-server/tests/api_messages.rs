//! Messages of the API client to Kafka and SQS, through the REAL daemon router
//! (sign-in, feature guard, access rules of the brokers and AWS pages) with
//! only the last step faked: what the broker answers. Production and read-only
//! ask a person, an agent is refused, and nothing is sent after the first copy
//! that was not confirmed.
//!
//! The `#[ignore]`d runs at the end use the real last step against throwaway
//! brokers: `cargo test -p otto-server --test it api_messages:: -- --ignored`
//! with `OTTO_TEST_KAFKA=host:port,topic` and
//! `OTTO_TEST_SQS=endpoint-url,queue-url` (an SQS-compatible server).

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::Utc;
use otto_apiclient::engine::ApiClientCtx;
use otto_core::auth::RoleChecker;
use otto_core::domain::{Capability, Feature, SessionKind, User};
use otto_core::{Error, Id};
use otto_messaging::{KafkaRecord, MessagingCtx, SendFailure, SqsMessage};
use otto_rbac::AuthRepo;
use otto_server::ServerCtx;
use otto_state::{DbPool, NewSession, SessionsRepo};
use serde_json::{json, Value};

/// What reached the broker, and what it answers next (then: confirmed).
#[derive(Default)]
struct Broker {
    /// `(place, body, confirmed by a person)`.
    got: Mutex<Vec<(String, String, bool)>>,
    next: Mutex<VecDeque<Option<SendFailure>>>,
}

impl Broker {
    fn take(&self, place: String, body: String, confirmed: bool) -> Result<usize, SendFailure> {
        let mut got = self.got.lock().unwrap();
        got.push((place, body, confirmed));
        match self.next.lock().unwrap().pop_front().flatten() {
            Some(failure) => Err(failure),
            None => Ok(got.len()),
        }
    }

    fn count(&self) -> usize {
        self.got.lock().unwrap().len()
    }

    /// The first copy arrives, the second fails with `error`.
    fn fail_second(&self, error: Error, certain: bool) {
        *self.next.lock().unwrap() = [None, Some(SendFailure { error, certain })].into();
    }
}

/// The daemon's own context, except for the produce and the send.
struct Host {
    ctx: ServerCtx,
    broker: Arc<Broker>,
}

#[async_trait]
impl MessagingCtx for Host {
    fn engine(&self) -> Arc<dyn ApiClientCtx> {
        MessagingCtx::engine(&self.ctx)
    }
    fn pool(&self) -> DbPool {
        MessagingCtx::pool(&self.ctx)
    }
    fn roles(&self) -> &Arc<dyn RoleChecker> {
        MessagingCtx::roles(&self.ctx)
    }
    fn kafka(&self) -> &dyn otto_brokers::BrokersCtx {
        MessagingCtx::kafka(&self.ctx)
    }
    fn aws(&self) -> Arc<dyn otto_aws::AwsCtx> {
        MessagingCtx::aws(&self.ctx)
    }
    async fn kafka_produce(
        &self,
        _: &User,
        id: &Id,
        record: KafkaRecord,
        confirmed: bool,
    ) -> Result<(i32, i64), SendFailure> {
        let body = String::from_utf8(record.value).unwrap();
        let place = format!("{id}/{}", record.topic);
        let n = self.broker.take(place, body, confirmed)?;
        Ok((0, n as i64))
    }
    async fn sqs_send(
        &self,
        _: &User,
        id: &Id,
        message: SqsMessage,
    ) -> Result<String, SendFailure> {
        let place = format!("{id} {}", message.queue_url);
        let n = self.broker.take(place, message.body, false)?;
        Ok(format!("id-{n}"))
    }
}

struct Daemon {
    base: String,
    http: reqwest::Client,
    pool: DbPool,
    broker: Arc<Broker>,
    alice: String,
    /// A session of alice's.
    agent: String,
    /// An editor without the Message Brokers grant.
    bob: String,
    _tmp: tempfile::TempDir,
}

impl Daemon {
    async fn post(&self, token: &str, path: &str, body: Value) -> (u16, Value) {
        let url = format!("{}/api/v1{path}", self.base);
        let req = self.http.post(url).bearer_auth(token).json(&body);
        let resp = req.send().await.unwrap();
        let status = resp.status().as_u16();
        let text = resp.text().await.unwrap_or_default();
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    async fn send(&self, token: &str, message: Value, confirm: bool) -> (u16, Value) {
        let body = json!({"message": message, "body": r#"{"n": {{$index}}}"#, "confirm": confirm});
        self.post(token, "/workspaces/wa/api-client/messages/send", body)
            .await
    }

    async fn history(&self) -> i64 {
        sqlx::query_scalar("SELECT COUNT(*) FROM api_history")
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }
}

fn kafka(cluster: &str, count: u32) -> Value {
    json!({"target": {"kind": "kafka", "cluster_id": cluster, "topic": "orders"}, "count": count})
}

const QUEUE: &str = "https://sqs.eu-west-1.amazonaws.com/123456789012/jobs";

fn sqs(account: &str, count: u32) -> Value {
    json!({
        "target": {"kind": "sqs", "account_id": account, "queue_url": QUEUE}, "count": count
    })
}

async fn user(pool: &DbPool, id: &str, root: bool) -> String {
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, display_name, is_root, created_at)
         VALUES (?, ?, 'x', ?, ?, ?)",
    )
    .bind(id)
    .bind(id)
    .bind(id)
    .bind(root as i64)
    .bind(Utc::now().to_rfc3339())
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO workspace_members (workspace_id, user_id, role) VALUES ('wa', ?, 'editor')",
    )
    .bind(id)
    .execute(pool)
    .await
    .unwrap();
    otto_state::GrantsRepo::new(pool.clone())
        .set_grants(id, &[(Feature::ApiClient, Capability::Admin)])
        .await
        .unwrap();
    AuthRepo::new(pool.clone())
        .issue_api_token(&id.to_string(), Some("ui"))
        .await
        .unwrap()
        .0
}

async fn cluster(pool: &DbPool, id: &str, servers: &str, environment: &str, read_only: bool) {
    sqlx::query(
        "INSERT INTO broker_clusters (id, name, bootstrap_servers, environment, read_only,
                                      created_by, created_at)
         VALUES (?, ?, ?, ?, ?, 'alice', ?)",
    )
    .bind(id)
    .bind(format!("{id} cluster"))
    .bind(servers)
    .bind(environment)
    .bind(read_only as i64)
    .bind(Utc::now().to_rfc3339())
    .execute(pool)
    .await
    .unwrap();
}

/// `fake`: the last step answers from [`Broker`]; otherwise it is the daemon's.
async fn boot(fake: bool) -> Daemon {
    let tmp = tempfile::tempdir().unwrap();
    let pool = otto_state::db::test_pool().await;
    sqlx::query(
        "INSERT INTO workspaces (id, name, root_path, settings_json, archived, created_at)
         VALUES ('wa', 'wa', '/tmp', '{}', 0, ?)",
    )
    .bind(Utc::now().to_rfc3339())
    .execute(&pool)
    .await
    .unwrap();
    let alice = user(&pool, "alice", true).await;
    let bob = user(&pool, "bob", false).await;
    for (id, environment, read_only) in [
        ("dev", "dev", false),
        ("live", "prod", false),
        ("frozen", "dev", true),
    ] {
        // Nothing listens there: only the fake answers.
        cluster(&pool, id, "127.0.0.1:1", environment, read_only).await;
    }
    for (id, environment) in [("aws-dev", "dev"), ("aws-live", "prod")] {
        sqlx::query(
            "INSERT INTO aws_accounts (id, name, auth_mode, profile, environment, created_at,
                                       updated_at)
             VALUES (?, ?, 'profile', 'otto-test-no-such-profile', ?, ?, ?)",
        )
        .bind(id)
        .bind(format!("{id} account"))
        .bind(environment)
        .bind(Utc::now().to_rfc3339())
        .bind(Utc::now().to_rfc3339())
        .execute(&pool)
        .await
        .unwrap();
    }
    let session = SessionsRepo::new(pool.clone())
        .create(NewSession {
            workspace_id: "wa".into(),
            kind: SessionKind::Agent,
            provider: "claude".into(),
            title: "Orders".into(),
            cwd: tmp.path().to_string_lossy().to_string(),
            provider_session_id: None,
            connection_id: None,
            created_by: "alice".into(),
            meta: json!({}),
        })
        .await
        .unwrap();
    let (agent, _) = AuthRepo::new(pool.clone())
        .issue_session_api_token(&"alice".to_string(), &session.id)
        .await
        .unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let mut ctx = ServerCtx::for_tests(&pool, tmp.path()).await;
    ctx.base_url = base.clone();
    let broker = Arc::new(Broker::default());
    let (api, root) = if fake {
        let host = Host {
            ctx: ctx.clone(),
            broker: broker.clone(),
        };
        (vec![otto_messaging::api_router(Arc::new(host))], vec![])
    } else {
        otto_server::modules::module_routers(&ctx)
    };
    let app = otto_server::build_router(ctx, api, root);
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Daemon {
        base,
        http: reqwest::Client::new(),
        pool,
        broker,
        alice,
        agent,
        bob,
        _tmp: tmp,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_guarded_connection_asks_a_person_for_each_send() {
    let d = boot(true).await;
    for (message, facts) in [
        (
            kafka("live", 2),
            ["production Kafka", "live cluster", "orders"],
        ),
        (
            kafka("frozen", 2),
            ["read-only Kafka", "frozen cluster", "orders"],
        ),
        (
            sqs("aws-live", 2),
            ["production SQS", "aws-live account", "jobs"],
        ),
    ] {
        let before = d.broker.count();
        let (status, body) = d.send(&d.alice, message.clone(), false).await;
        assert_eq!(status, 409, "{body}");
        let text = body["message"].as_str().unwrap();
        assert!(
            text.contains("needs_confirm=production: 2 messages"),
            "{text}"
        );
        for fact in facts {
            assert!(text.contains(fact), "{fact}: {text}");
        }
        assert_eq!(d.broker.count(), before, "nothing leaves before the answer");

        let (status, body) = d.send(&d.alice, message.clone(), true).await;
        assert_eq!(
            (status, &body["ok"], &body["confirmed"]),
            (200, &json!(true), &json!(2))
        );
        assert_eq!(d.broker.count(), before + 2);
        // One answer is for one send.
        let (status, _) = d.send(&d.alice, message, false).await;
        assert_eq!(status, 409);
    }
    let got = d.broker.got.lock().unwrap();
    // The person's word reaches the cluster's own guard too.
    assert!(got[..4].iter().all(|(_, _, confirmed)| *confirmed));
    assert_eq!(
        (got[0].0.as_str(), got[0].1.as_str()),
        ("live/orders", r#"{"n": 1}"#)
    );
    assert_eq!(got[5].0, format!("aws-live {QUEUE}"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_is_refused_where_a_person_is_asked() {
    let d = boot(true).await;
    for message in [kafka("live", 1), kafka("frozen", 1), sqs("aws-live", 1)] {
        for confirm in [false, true] {
            let (status, body) = d.send(&d.agent, message.clone(), confirm).await;
            assert_eq!(status, 403, "{body}");
            let text = body["message"].as_str().unwrap();
            assert!(text.contains("only a person can send to it"), "{text}");
        }
    }
    assert_eq!(d.broker.count(), 0);
    // Anywhere else it may send, as with the brokers page.
    for message in [kafka("dev", 1), sqs("aws-dev", 1)] {
        let (status, body) = d.send(&d.agent, message, false).await;
        assert_eq!((status, &body["ok"]), (200, &json!(true)), "{body}");
    }
    assert_eq!(d.broker.count(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sending_stops_at_the_first_copy_that_fails() {
    let d = boot(true).await;
    for (n, (message, error, certain, outcome)) in [
        (
            kafka("dev", 3),
            Error::Upstream("kafka: timed out".into()),
            false,
            "unknown",
        ),
        (
            kafka("dev", 3),
            Error::Upstream("kafka: too large".into()),
            true,
            "rejected",
        ),
        (
            sqs("aws-dev", 3),
            Error::Upstream("aws timed out".into()),
            false,
            "unknown",
        ),
        (
            sqs("aws-dev", 3),
            Error::Invalid("no such queue".into()),
            true,
            "rejected",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        d.broker.fail_second(error, certain);
        let (status, body) = d.send(&d.alice, message, false).await;
        assert_eq!(status, 200, "what was sent is an answer: {body}");
        assert_eq!(
            (&body["ok"], &body["confirmed"]),
            (&json!(false), &json!(1))
        );
        let copies = body["deliveries"].as_array().unwrap();
        assert_eq!(copies.len(), 2, "{body}");
        assert_eq!(copies[0]["outcome"], "confirmed");
        assert_eq!(copies[1]["outcome"], outcome);
        assert!(body["problem"].is_string(), "{body}");
        // The failed copy was not tried again, and the third never left.
        assert_eq!(d.broker.count(), (n + 1) * 2);
        assert_eq!(d.history().await, n as i64 + 1);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_pages_access_rules_still_decide() {
    let d = boot(true).await;
    for message in [kafka("dev", 1), sqs("aws-dev", 1)] {
        let (status, body) = d.send(&d.bob, message, true).await;
        assert!(matches!(status, 403 | 404), "{status} {body}");
    }
    assert_eq!(d.broker.count(), 0);
}

// ---------------------------------------------------------------------------
// Real brokers
// ---------------------------------------------------------------------------

/// The two halves of `first,second` in the environment variable `var`.
fn real(var: &str) -> (String, String) {
    let text = std::env::var(var).unwrap_or_else(|_| panic!("set {var}"));
    let (a, b) = text.split_once(',').expect("two values with a comma");
    (a.to_string(), b.to_string())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs a Kafka broker (OTTO_TEST_KAFKA=host:port,topic)"]
async fn a_real_kafka_gives_offsets() {
    let (servers, topic) = real("OTTO_TEST_KAFKA");
    let d = boot(false).await;
    cluster(&d.pool, "real", &servers, "dev", false).await;
    let message = json!({
        "target": {"kind": "kafka", "cluster_id": "real", "topic": topic},
        "partition": "0", "key": "k-{{$index}}", "count": 2,
        "headers": [{"key": "from", "value": "test"}]
    });
    let (status, body) = d.send(&d.alice, message, false).await;
    assert_eq!((status, &body["ok"]), (200, &json!(true)), "{body}");
    let offset = |i: usize| body["deliveries"][i]["offset"].as_i64().unwrap();
    assert_eq!(offset(1), offset(0) + 1);

    let message = json!({
        "target": {"kind": "kafka", "cluster_id": "real", "topic": topic}, "partition": "999"
    });
    let (_, body) = d.send(&d.alice, message, false).await;
    assert_eq!(body["deliveries"][0]["outcome"], "rejected", "{body}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs an SQS-compatible server (OTTO_TEST_SQS=endpoint-url,queue-url) and the aws CLI"]
async fn a_real_sqs_gives_message_ids() {
    let (endpoint, queue) = real("OTTO_TEST_SQS");
    let d = boot(false).await;
    let account = json!({
        "name": "throwaway", "auth_mode": "access_keys", "region": "eu-west-1",
        "access_key_id": "test", "secret_access_key": "test", "endpoint_url": endpoint
    });
    let (status, account) = d.post(&d.alice, "/aws/accounts", account).await;
    assert!((200..300).contains(&status), "{account}");
    let id = &account["id"];
    let message = json!({
        "target": {"kind": "sqs", "account_id": id, "queue_url": queue}, "count": 2,
        "headers": [{"key": "from", "value": "test"}]
    });
    let (status, body) = d.send(&d.alice, message, false).await;
    assert_eq!((status, &body["ok"]), (200, &json!(true)), "{body}");
    let ids: Vec<_> = (0..2)
        .map(|i| &body["deliveries"][i]["message_id"])
        .collect();
    assert!(ids[0].is_string() && ids[0] != ids[1], "{body}");

    let message = json!({
        "target": {"kind": "sqs", "account_id": id, "queue_url": format!("{queue}-missing")}
    });
    let (_, body) = d.send(&d.alice, message, false).await;
    assert_eq!(body["deliveries"][0]["outcome"], "rejected", "{body}");
}
