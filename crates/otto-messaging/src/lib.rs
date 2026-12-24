//! Messages of the API client: a saved request can be a message instead of an
//! HTTP call, delivered to Kafka, SQS, RabbitMQ or ActiveMQ.
//!
//! - [`types`]: the settings stored with the request (`extras.message`), the
//!   connections and what a send answers.
//! - `resolve`: variables and checks, before anything is opened.
//! - [`service`]: the one way a message is sent, from the page, a saved
//!   execute (agents) or an automation step.
//! - Four senders behind `Sender`. Kafka and SQS (`shared`) use the clusters
//!   of Message Brokers and the AWS accounts through [`MessagingCtx`];
//!   `rabbitmq` and `activemq` connect themselves (`dial`).
//! - `connections`: the RabbitMQ and ActiveMQ connections, and the list of all
//!   four kinds.
//!
//! Two rules hold everywhere. Sending is an outward action: a production
//! connection needs a person's word for every send, which an agent can never
//! give. And a send whose outcome is unknown is reported as unknown and never
//! tried again.

use std::sync::Arc;

use async_trait::async_trait;
use otto_apiclient::engine::ApiClientCtx;
use otto_aws::AwsCtx;
use otto_brokers::BrokersCtx;
use otto_core::auth::RoleChecker;
use otto_core::domain::{Environment, User};
use otto_core::{Error, Id, Result};
use otto_state::DbPool;
use serde_json::Value;

mod activemq;
mod connections;
mod dial;
mod hosts;
mod http;
mod rabbitmq;
mod resolve;
pub mod service;
mod shared;
mod stomp;
#[cfg(test)]
mod tests;
pub mod types;

pub use http::api_router;
pub use service::{ask_before_run, send_saved};

use resolve::Outgoing;
use types::{Delivery, Destination, TestConnectionResp};

/// A Kafka cluster or an AWS account, as its own page keeps it.
#[derive(Debug, Clone)]
pub struct SharedConnection {
    pub id: Id,
    pub name: String,
    pub environment: Environment,
    pub read_only: bool,
    pub summary: String,
    pub region: Option<String>,
}

/// One Kafka record.
#[derive(Debug, Clone)]
pub struct KafkaRecord {
    pub topic: String,
    pub partition: Option<i32>,
    pub key: Option<String>,
    pub value: Vec<u8>,
    pub headers: Vec<(String, String)>,
}

/// One SQS message.
#[derive(Debug, Clone)]
pub struct SqsMessage {
    pub queue_url: String,
    pub region: Option<String>,
    pub body: String,
    pub delay_seconds: Option<u32>,
    pub group_id: Option<String>,
    pub dedup_id: Option<String>,
    pub attributes: Option<Value>,
}

/// A failed Kafka or SQS send.
#[derive(Debug)]
pub struct SendFailure {
    pub error: Error,
    /// The broker certainly does not have the message. False: it may.
    pub certain: bool,
}

/// What messages need from the host daemon (impl in otto-server's
/// `modules/ctx_impls.rs`): the API client and the hosts of the two pages whose
/// connections are used here. The other methods are the same everywhere (tests
/// replace them); they apply the access rules, guards and audit of the
/// `/brokers` and `/aws` routes.
#[async_trait]
pub trait MessagingCtx: Send + Sync + 'static {
    /// The API client: environments, secrets, history, tunnels and routes.
    fn engine(&self) -> Arc<dyn ApiClientCtx>;
    fn pool(&self) -> DbPool;
    fn roles(&self) -> &Arc<dyn RoleChecker>;
    fn kafka(&self) -> &dyn BrokersCtx;
    fn aws(&self) -> Arc<dyn AwsCtx>;

    async fn kafka_clusters(&self, user: &User, wid: &Id) -> Result<Vec<SharedConnection>> {
        hosts::kafka_clusters(self.kafka(), self.pool(), user, wid).await
    }
    /// The cluster, once `user` may produce to it.
    async fn kafka_cluster(&self, user: &User, id: &Id) -> Result<SharedConnection> {
        hosts::kafka_cluster(self.kafka(), self.pool(), user, id).await
    }
    async fn kafka_topics(&self, user: &User, id: &Id) -> Result<Vec<Destination>> {
        hosts::kafka_topics(self.kafka(), self.pool(), user, id).await
    }
    async fn kafka_test(&self, user: &User, id: &Id) -> Result<TestConnectionResp> {
        hosts::kafka_test(self.kafka(), self.pool(), user, id).await
    }
    /// `confirmed`: a person confirmed the guarded cluster. The partition and
    /// offset the record got.
    async fn kafka_produce(
        &self,
        user: &User,
        id: &Id,
        record: KafkaRecord,
        confirmed: bool,
    ) -> std::result::Result<(i32, i64), SendFailure> {
        hosts::kafka_produce(self.kafka(), self.pool(), user, id, record, confirmed).await
    }

    async fn aws_accounts(&self, user: &User) -> Result<Vec<SharedConnection>> {
        hosts::aws_accounts(self.aws(), user).await
    }
    /// The account, once `user` may send with it.
    async fn aws_account(&self, user: &User, id: &Id) -> Result<SharedConnection> {
        hosts::aws_account(self.aws(), user, id).await
    }
    async fn sqs_queues(
        &self,
        user: &User,
        id: &Id,
        region: Option<&str>,
    ) -> Result<Vec<Destination>> {
        hosts::sqs_queues(self.aws(), user, id, region).await
    }
    async fn aws_test(&self, user: &User, id: &Id) -> Result<TestConnectionResp> {
        hosts::aws_test(self.aws(), user, id).await
    }
    /// The message id SQS gave it.
    async fn sqs_send(
        &self,
        user: &User,
        id: &Id,
        message: SqsMessage,
    ) -> std::result::Result<String, SendFailure> {
        hosts::sqs_send(self.aws(), user, id, message).await
    }
}

/// An open way to one broker.
#[async_trait]
trait Sender: Send {
    /// Hand over one copy and wait for the broker's word on it. Called once per
    /// copy, never again for the same one.
    async fn deliver(&mut self, message: &Outgoing) -> Delivery;
    async fn close(self: Box<Self>);
}

/// An error's own words, without the kind the API puts in front of them.
fn reason(error: &Error) -> String {
    match error {
        Error::NotFound(text)
        | Error::Forbidden(text)
        | Error::Conflict(text)
        | Error::Invalid(text)
        | Error::Upstream(text) => text.clone(),
        other => other.public_message(),
    }
}
