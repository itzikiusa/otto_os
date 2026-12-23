//! What a message is, where it goes and what the broker said about it. The
//! settings are stored with the request (`extras.message`); every text field
//! may hold `{{variables}}`, a connection id never does.

use otto_core::domain::Environment;
use otto_core::k8s_route::ForwardTarget;
use otto_core::Id;
use serde::{Deserialize, Serialize};

/// The most copies one send delivers.
pub const MAX_COPIES: u32 = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BrokerKind {
    Kafka,
    Sqs,
    Rabbitmq,
    Activemq,
}

impl BrokerKind {
    pub fn as_str(self) -> &'static str {
        match self {
            BrokerKind::Kafka => "kafka",
            BrokerKind::Sqs => "sqs",
            BrokerKind::Rabbitmq => "rabbitmq",
            BrokerKind::Activemq => "activemq",
        }
    }

    /// For people.
    pub fn title(self) -> &'static str {
        match self {
            BrokerKind::Kafka => "Kafka",
            BrokerKind::Sqs => "SQS",
            BrokerKind::Rabbitmq => "RabbitMQ",
            BrokerKind::Activemq => "ActiveMQ",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        [Self::Kafka, Self::Sqs, Self::Rabbitmq, Self::Activemq]
            .into_iter()
            .find(|kind| kind.as_str() == text)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DestinationKind {
    #[default]
    Queue,
    Topic,
}

/// Where the message goes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum MessageTarget {
    Kafka {
        #[serde(default)]
        cluster_id: Id,
        #[serde(default)]
        topic: String,
    },
    Sqs {
        #[serde(default)]
        account_id: Id,
        /// Empty: the account's own region.
        #[serde(default)]
        region: String,
        #[serde(default)]
        queue_url: String,
    },
    Rabbitmq {
        #[serde(default)]
        connection_id: Id,
        /// Empty: the default exchange, where the routing key names a queue.
        #[serde(default)]
        exchange: String,
        #[serde(default)]
        routing_key: String,
    },
    Activemq {
        #[serde(default)]
        connection_id: Id,
        #[serde(default)]
        destination_kind: DestinationKind,
        #[serde(default)]
        destination: String,
    },
}

impl MessageTarget {
    pub fn kind(&self) -> BrokerKind {
        match self {
            MessageTarget::Kafka { .. } => BrokerKind::Kafka,
            MessageTarget::Sqs { .. } => BrokerKind::Sqs,
            MessageTarget::Rabbitmq { .. } => BrokerKind::Rabbitmq,
            MessageTarget::Activemq { .. } => BrokerKind::Activemq,
        }
    }

    pub fn connection_id(&self) -> &Id {
        match self {
            MessageTarget::Kafka { cluster_id, .. } => cluster_id,
            MessageTarget::Sqs { account_id, .. } => account_id,
            MessageTarget::Rabbitmq { connection_id, .. }
            | MessageTarget::Activemq { connection_id, .. } => connection_id,
        }
    }

    /// The destination as people write it.
    pub fn destination(&self) -> String {
        match self {
            MessageTarget::Kafka { topic, .. } => topic.clone(),
            MessageTarget::Sqs { queue_url, .. } => queue_url
                .rsplit('/')
                .next()
                .unwrap_or(queue_url)
                .to_string(),
            MessageTarget::Rabbitmq {
                exchange,
                routing_key,
                ..
            } => {
                if exchange.is_empty() {
                    routing_key.clone()
                } else if routing_key.is_empty() {
                    format!("exchange {exchange}")
                } else {
                    format!("{exchange} / {routing_key}")
                }
            }
            MessageTarget::Activemq {
                destination_kind,
                destination,
                ..
            } => match destination_kind {
                DestinationKind::Queue => destination.clone(),
                DestinationKind::Topic => format!("topic {destination}"),
            },
        }
    }

    /// The address saved as the request's url. Its host is the connection id:
    /// that is what a stored secret is bound to, by the same rule as the host
    /// of an HTTP request.
    pub fn url(&self) -> String {
        format!(
            "{}://{}/{}",
            self.kind().as_str(),
            self.connection_id(),
            self.destination()
        )
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BodyFormat {
    #[default]
    Json,
    Text,
    Base64,
}

/// What a JMS consumer receives.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JmsType {
    #[default]
    Text,
    Bytes,
}

/// A header, attribute or property.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MessageField {
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub value: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    /// SQS only: `String` (default), `Number` or `Binary` (base64).
    #[serde(default, rename = "type", skip_serializing_if = "Option::is_none")]
    pub data_type: Option<String>,
}

fn yes() -> bool {
    true
}

fn one() -> u32 {
    1
}

/// Everything of a message but its body. Fields a broker has no use for are
/// kept (a person switching brokers gets them back) and not sent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MessageSettings {
    pub target: MessageTarget,
    #[serde(default)]
    pub body_format: BodyFormat,
    #[serde(default)]
    pub headers: Vec<MessageField>,
    /// How many copies; `{{$index}}` counts them from 1.
    #[serde(default = "one")]
    pub count: u32,

    // Kafka
    #[serde(default)]
    pub key: String,
    /// Empty: Kafka picks it from the key.
    #[serde(default)]
    pub partition: String,

    // SQS
    #[serde(default)]
    pub group_id: String,
    #[serde(default)]
    pub dedup_id: String,
    #[serde(default)]
    pub delay_seconds: Option<u32>,

    // RabbitMQ and ActiveMQ
    #[serde(default = "yes")]
    pub persistent: bool,
    #[serde(default)]
    pub priority: Option<u8>,
    #[serde(default)]
    pub ttl_ms: Option<u64>,
    #[serde(default)]
    pub correlation_id: String,
    #[serde(default)]
    pub reply_to: String,
    /// The `type` property (JMSType on ActiveMQ).
    #[serde(default)]
    pub message_type: String,

    // RabbitMQ
    /// Off: a message no queue takes is dropped by the broker and still counts
    /// as confirmed.
    #[serde(default = "yes")]
    pub mandatory: bool,
    /// Empty: follows the body format.
    #[serde(default)]
    pub content_type: String,
    #[serde(default)]
    pub message_id: String,

    // ActiveMQ
    #[serde(default)]
    pub jms_type: JmsType,
}

/// `POST …/api-client/messages/send`.
#[derive(Debug, Clone, Deserialize)]
pub struct SendMessageReq {
    pub message: MessageSettings,
    #[serde(default)]
    pub body: String,
    /// The environment for `{{variables}}`, as in `…/execute`.
    #[serde(default)]
    pub environment_id: Option<Id>,
    /// Request-scoped overrides.
    #[serde(default)]
    pub vars: Option<serde_json::Value>,
    /// The saved request this is, for its history.
    #[serde(default)]
    pub request_id: Option<Id>,
    #[serde(default)]
    pub name: Option<String>,
    /// A person agreed to deliver to a production connection.
    #[serde(default)]
    pub confirm: bool,
    /// A person agreed to send a stored secret to a connection it is new to.
    #[serde(default)]
    pub confirm_new_host: bool,
    /// The name of the connection's Kubernetes target, typed to go through a
    /// production cluster (`409 needs_confirm=k8s_prod`).
    #[serde(default)]
    pub confirm_target: Option<String>,
}

/// What is known about one copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// The broker has it.
    Confirmed,
    /// The broker could not route it to any queue and gave it back.
    Returned,
    /// The broker refused it.
    Rejected,
    /// No answer after it was handed over: it may or may not have arrived.
    Unknown,
    /// Never handed over.
    NotSent,
}

/// One copy and what the broker confirmed about it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Delivery {
    /// From 1.
    pub index: u32,
    pub outcome: Outcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partition: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    /// RabbitMQ's confirm number on this connection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirm: Option<u64>,
    /// ActiveMQ's receipt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt: Option<String>,
    pub duration_ms: i64,
}

impl Delivery {
    pub fn new(outcome: Outcome) -> Self {
        Self {
            index: 0,
            outcome,
            detail: None,
            partition: None,
            offset: None,
            message_id: None,
            confirm: None,
            receipt: None,
            duration_ms: 0,
        }
    }

    pub fn with(outcome: Outcome, detail: impl Into<String>) -> Self {
        Self {
            detail: Some(detail.into()),
            ..Self::new(outcome)
        }
    }
}

/// The answer to a send. `ok` only when the broker confirmed every copy.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SendMessageResp {
    pub ok: bool,
    pub kind: BrokerKind,
    pub connection_id: Id,
    pub connection: String,
    pub environment: Environment,
    pub destination: String,
    /// Copies asked for.
    pub count: u32,
    pub confirmed: u32,
    /// The copies attempted, in order. Sending stops at the first that is not
    /// confirmed.
    pub deliveries: Vec<Delivery>,
    /// One sentence for a person when `ok` is false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    pub duration_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history_id: Option<Id>,
}

// ---------------------------------------------------------------------------
// Connections
// ---------------------------------------------------------------------------

/// One connection a message can go to, whichever page owns it.
#[derive(Debug, Clone, Serialize)]
pub struct MessageConnection {
    pub kind: BrokerKind,
    pub id: Id,
    pub name: String,
    pub environment: Environment,
    /// A read-only Kafka cluster asks before each send, like production.
    pub read_only: bool,
    /// The address, for the list.
    pub summary: String,
    /// SQS: the account's region.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    /// RabbitMQ and ActiveMQ connections, which are edited here. Kafka
    /// clusters and AWS accounts are edited on their own pages.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub settings: Option<ConnectionSettings>,
}

impl MessageConnection {
    /// Whether a send must be confirmed by a person.
    pub fn asks(&self) -> bool {
        self.environment.is_production() || self.read_only
    }
}

/// A RabbitMQ or ActiveMQ connection without its secrets.
#[derive(Debug, Clone, Serialize)]
pub struct ConnectionSettings {
    pub workspace_id: Id,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flavour: Option<String>,
    pub hosts: String,
    pub port: u16,
    pub vhost: String,
    pub username: String,
    pub has_password: bool,
    pub tls: bool,
    pub ca_pem: Option<String>,
    pub client_cert_pem: Option<String>,
    pub has_client_key: bool,
    pub ssh_connection_id: Option<Id>,
    pub k8s_route: Option<ForwardTarget>,
}

/// A connection list that could not be read, beside those that could.
#[derive(Debug, Clone, Serialize)]
pub struct ConnectionsProblem {
    pub kind: BrokerKind,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct MessageConnections {
    pub connections: Vec<MessageConnection>,
    pub problems: Vec<ConnectionsProblem>,
}

/// Create or replace a RabbitMQ or ActiveMQ connection.
#[derive(Debug, Clone, Deserialize)]
pub struct UpsertMessageConnectionReq {
    pub kind: BrokerKind,
    #[serde(default)]
    pub flavour: Option<String>,
    pub name: String,
    #[serde(default)]
    pub environment: Environment,
    #[serde(default)]
    pub hosts: String,
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default)]
    pub vhost: String,
    #[serde(default)]
    pub username: String,
    /// Absent keeps the stored one, empty clears it.
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default)]
    pub tls: bool,
    #[serde(default)]
    pub ca_pem: Option<String>,
    #[serde(default)]
    pub client_cert_pem: Option<String>,
    /// Absent keeps the stored one, empty clears it.
    #[serde(default)]
    pub client_key: Option<String>,
    #[serde(default)]
    pub ssh_connection_id: Option<Id>,
    #[serde(default)]
    pub k8s_route: Option<ForwardTarget>,
}

/// Try a connection: a saved one, or what the form holds (with `id`, keys left
/// out of the form are the saved ones).
#[derive(Debug, Clone, Deserialize)]
pub struct TestConnectionReq {
    pub kind: BrokerKind,
    #[serde(default)]
    pub id: Option<Id>,
    #[serde(default)]
    pub draft: Option<UpsertMessageConnectionReq>,
    #[serde(default)]
    pub confirm_target: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TestConnectionResp {
    pub ok: bool,
    pub message: String,
    pub latency_ms: i64,
}

/// A topic or queue the broker listed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Destination {
    pub value: String,
    pub label: String,
    /// SQS: a FIFO queue, which needs a group id.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub fifo: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Destinations {
    /// False: this broker has no list to ask for; the name is typed.
    pub listed: bool,
    pub destinations: Vec<Destination>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_saved_message_reads_back_with_its_defaults() {
        let settings: MessageSettings = serde_json::from_value(json!({
            "target": {"kind": "rabbitmq", "connection_id": "c1", "exchange": "", "routing_key": "orders"}
        }))
        .unwrap();
        assert!(settings.persistent && settings.mandatory);
        assert_eq!(settings.count, 1);
        assert_eq!(settings.target.destination(), "orders");
        assert_eq!(settings.target.url(), "rabbitmq://c1/orders");
        let again: MessageSettings =
            serde_json::from_value(serde_json::to_value(&settings).unwrap()).unwrap();
        assert_eq!(again, settings);
    }

    #[test]
    fn every_target_names_its_connection_and_destination() {
        let cases = [
            (
                json!({"kind": "kafka", "cluster_id": "k", "topic": "orders"}),
                "k",
                "orders",
            ),
            (
                json!({"kind": "sqs", "account_id": "a", "region": "eu-west-1",
                       "queue_url": "https://sqs.eu-west-1.amazonaws.com/1/jobs.fifo"}),
                "a",
                "jobs.fifo",
            ),
            (
                json!({"kind": "rabbitmq", "connection_id": "r", "exchange": "events", "routing_key": "a.b"}),
                "r",
                "events / a.b",
            ),
            (
                json!({"kind": "rabbitmq", "connection_id": "r", "exchange": "events", "routing_key": ""}),
                "r",
                "exchange events",
            ),
            (
                json!({"kind": "activemq", "connection_id": "q", "destination_kind": "topic", "destination": "news"}),
                "q",
                "topic news",
            ),
        ];
        for (value, id, destination) in cases {
            let target: MessageTarget = serde_json::from_value(value).unwrap();
            assert_eq!(target.connection_id(), id);
            assert_eq!(target.destination(), destination);
            assert_eq!(
                BrokerKind::parse(target.kind().as_str()),
                Some(target.kind())
            );
        }
    }
}
