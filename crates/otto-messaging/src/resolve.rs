//! From saved settings to one copy ready for a broker: variables filled in and
//! everything checked that would otherwise fail, or be silently wrong, after a
//! connection is open.

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use otto_apiclient::engine::{substitute, unresolved_placeholders};
use otto_core::api::ExecuteApiReq;
use otto_core::{Error, Result};
use serde_json::{json, Map, Value};

use crate::types::*;

/// The longest name AMQP 0-9-1 can carry (exchange, key, property).
const AMQP_NAME_MAX: usize = 255;
/// SQS delays at most 15 minutes.
const SQS_DELAY_MAX: u32 = 900;

/// One copy, with no variable left in it.
#[derive(Debug, Clone)]
pub struct Outgoing {
    pub index: u32,
    pub settings: MessageSettings,
    pub body: Vec<u8>,
}

impl Outgoing {
    /// The headers that are sent.
    pub fn headers(&self) -> impl Iterator<Item = &MessageField> {
        self.settings.headers.iter()
    }

    /// The body as text; settings that need it were checked in [`resolve`].
    pub fn text(&self) -> Result<&str> {
        std::str::from_utf8(&self.body)
            .map_err(|_| Error::Invalid("the body is not text: choose a binary message".into()))
    }
}

/// The text fields this broker reads, by name.
fn used_fields(s: &MessageSettings) -> Vec<(&'static str, &str)> {
    match &s.target {
        MessageTarget::Kafka { topic, .. } => vec![
            ("topic", topic.as_str()),
            ("key", s.key.as_str()),
            ("partition", s.partition.as_str()),
        ],
        MessageTarget::Sqs {
            region, queue_url, ..
        } => vec![
            ("region", region.as_str()),
            ("queue_url", queue_url.as_str()),
            ("group_id", s.group_id.as_str()),
            ("dedup_id", s.dedup_id.as_str()),
        ],
        MessageTarget::Rabbitmq {
            exchange,
            routing_key,
            ..
        } => vec![
            ("exchange", exchange.as_str()),
            ("routing_key", routing_key.as_str()),
            ("correlation_id", s.correlation_id.as_str()),
            ("reply_to", s.reply_to.as_str()),
            ("message_type", s.message_type.as_str()),
            ("content_type", s.content_type.as_str()),
            ("message_id", s.message_id.as_str()),
        ],
        MessageTarget::Activemq { destination, .. } => vec![
            ("destination", destination.as_str()),
            ("correlation_id", s.correlation_id.as_str()),
            ("reply_to", s.reply_to.as_str()),
            ("message_type", s.message_type.as_str()),
        ],
    }
}

/// The message written as a request, so the API client's own rules (a stored
/// secret stays with the host it belongs to, no `{{variable}}` is sent as it
/// is) apply to it unchanged. Its host is the connection id.
pub fn as_request(s: &MessageSettings, body: &str) -> Result<ExecuteApiReq> {
    let mut rows: Vec<Value> = s
        .headers
        .iter()
        .filter(|h| h.enabled && !h.key.trim().is_empty())
        .map(|h| json!({"key": h.key, "value": h.value, "enabled": true}))
        .collect();
    rows.extend(
        used_fields(s)
            .into_iter()
            .map(|(key, value)| json!({"key": key, "value": value, "enabled": true})),
    );
    serde_json::from_value(json!({
        "method": s.target.kind().as_str().to_ascii_uppercase(),
        "url": format!("{}://{}/", s.target.kind().as_str(), s.target.connection_id()),
        "headers": rows,
        "query": [],
        "body_mode": "raw",
        "body": body,
        "auth": {"type": "none"},
    }))
    .map_err(|e| Error::Internal(format!("message as a request: {e}")))
}

/// What can be told without variables or a connection.
pub fn check(s: &MessageSettings) -> Result<()> {
    let id = s.target.connection_id();
    if id.trim().is_empty() {
        return Err(Error::Invalid(format!(
            "pick a {} connection",
            s.target.kind().title()
        )));
    }
    // Who must confirm depends on the connection, so it is never a variable.
    if id.contains("{{") {
        return Err(Error::Invalid(
            "a connection can't be a variable: pick one from the list".into(),
        ));
    }
    if s.count == 0 || s.count > MAX_COPIES {
        return Err(Error::Invalid(format!(
            "send between 1 and {MAX_COPIES} copies"
        )));
    }
    Ok(())
}

/// Copy `index` (from 1) with `vars` filled in; `{{$index}}` is its number and
/// `{{$guid}}` and friends are new for each copy.
pub fn resolve(
    settings: &MessageSettings,
    body: &str,
    vars: &Map<String, Value>,
    index: u32,
) -> Result<Outgoing> {
    let mut vars = vars.clone();
    vars.insert("$index".into(), Value::String(index.to_string()));
    let missing = unresolved_placeholders(&as_request(settings, body)?, &vars);
    if !missing.is_empty() {
        let names: Vec<String> = missing.iter().map(|n| format!("{{{{{n}}}}}")).collect();
        return Err(Error::Invalid(format!(
            "not sent: no value for {} (set it in the environment)",
            names.join(", ")
        )));
    }
    let fill = |text: &str| substitute(text, &vars);
    let mut out = settings.clone();
    out.headers = settings
        .headers
        .iter()
        .filter(|h| h.enabled && !h.key.trim().is_empty())
        .map(|h| MessageField {
            key: fill(h.key.trim()),
            value: fill(&h.value),
            ..h.clone()
        })
        .collect();
    for text in [
        &mut out.key,
        &mut out.partition,
        &mut out.group_id,
        &mut out.dedup_id,
        &mut out.correlation_id,
        &mut out.reply_to,
        &mut out.message_type,
        &mut out.content_type,
        &mut out.message_id,
    ] {
        *text = fill(text);
    }
    match &mut out.target {
        MessageTarget::Kafka { topic, .. } => *topic = fill(topic).trim().to_string(),
        MessageTarget::Sqs {
            region, queue_url, ..
        } => {
            *region = fill(region).trim().to_string();
            *queue_url = fill(queue_url).trim().to_string();
        }
        MessageTarget::Rabbitmq {
            exchange,
            routing_key,
            ..
        } => {
            *exchange = fill(exchange).trim().to_string();
            *routing_key = fill(routing_key);
        }
        MessageTarget::Activemq { destination, .. } => {
            *destination = fill(destination).trim().to_string();
        }
    }
    let text = fill(body);
    let body = match settings.body_format {
        BodyFormat::Base64 => {
            let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
            B64.decode(compact.as_bytes())
                .map_err(|e| Error::Invalid(format!("the body is not valid base64: {e}")))?
        }
        BodyFormat::Json => {
            if !text.trim().is_empty() {
                serde_json::from_str::<serde::de::IgnoredAny>(&text)
                    .map_err(|e| Error::Invalid(format!("the body is not valid JSON: {e}")))?;
            }
            text.into_bytes()
        }
        BodyFormat::Text => text.into_bytes(),
    };
    let message = Outgoing {
        index,
        settings: out,
        body,
    };
    check_for_broker(&message)?;
    Ok(message)
}

fn check_for_broker(m: &Outgoing) -> Result<()> {
    let s = &m.settings;
    let invalid = |text: &str| Err(Error::Invalid(text.to_string()));
    // Kafka headers may repeat; the others keep one value per name.
    if !matches!(s.target, MessageTarget::Kafka { .. }) {
        let mut seen = std::collections::HashSet::new();
        if let Some(twice) = m.headers().find(|h| !seen.insert(h.key.as_str())) {
            return Err(Error::Invalid(format!("'{}' is there twice", twice.key)));
        }
    }
    match &s.target {
        MessageTarget::Kafka { topic, .. } => {
            if topic.is_empty() {
                return invalid("pick a topic");
            }
            partition(&s.partition)?;
        }
        MessageTarget::Sqs { queue_url, .. } => {
            if queue_url.is_empty() {
                return invalid("pick a queue");
            }
            if s.body_format == BodyFormat::Base64 {
                return invalid("SQS messages are text: write the body as JSON or text");
            }
            if m.body.is_empty() {
                return invalid("SQS does not accept an empty message");
            }
            let fifo = queue_url.ends_with(".fifo");
            if fifo && s.group_id.is_empty() {
                return invalid("a FIFO queue needs a message group id");
            }
            if fifo && s.delay_seconds.is_some_and(|d| d > 0) {
                return invalid("a FIFO queue has one delay for all messages, set on the queue");
            }
            if s.delay_seconds.is_some_and(|d| d > SQS_DELAY_MAX) {
                return invalid("SQS delays a message by at most 900 seconds");
            }
            sqs_attributes(m)?;
        }
        MessageTarget::Rabbitmq {
            exchange,
            routing_key,
            ..
        } => {
            if exchange.is_empty() && routing_key.is_empty() {
                return invalid("name a queue, or an exchange");
            }
            let mut names = vec![
                exchange,
                routing_key,
                &s.correlation_id,
                &s.reply_to,
                &s.message_type,
                &s.content_type,
                &s.message_id,
            ];
            names.extend(m.headers().map(|h| &h.key));
            if names.iter().any(|name| name.len() > AMQP_NAME_MAX) {
                return invalid(
                    "RabbitMQ names (exchange, routing key, property) are at most 255 bytes",
                );
            }
        }
        MessageTarget::Activemq { destination, .. } => {
            if destination.is_empty() {
                return invalid("name a queue or a topic");
            }
            if s.priority.is_some_and(|p| p > 9) {
                return invalid("ActiveMQ priorities go from 0 to 9");
            }
            if s.jms_type == JmsType::Text && m.text()?.contains('\0') {
                return invalid("a TextMessage can't hold a zero byte: send a BytesMessage");
            }
            crate::stomp::check_properties(m)?;
        }
    }
    Ok(())
}

/// A Kafka partition; empty lets Kafka choose.
pub fn partition(text: &str) -> Result<Option<i32>> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    text.parse::<i32>()
        .ok()
        .filter(|p| *p >= 0)
        .map(Some)
        .ok_or_else(|| Error::Invalid(format!("'{text}' is not a partition number")))
}

/// SQS message attributes in the shape the AWS API takes.
pub fn sqs_attributes(m: &Outgoing) -> Result<Option<Value>> {
    let mut out = Map::new();
    for field in m.headers() {
        let data_type = field.data_type.as_deref().unwrap_or("String");
        let value = match data_type.split('.').next().unwrap_or(data_type) {
            "String" => json!({"DataType": data_type, "StringValue": field.value}),
            "Number" => {
                if field.value.trim().parse::<f64>().is_err() {
                    return Err(Error::Invalid(format!(
                        "attribute '{}' is not a number",
                        field.key
                    )));
                }
                json!({"DataType": data_type, "StringValue": field.value.trim()})
            }
            "Binary" => {
                B64.decode(field.value.trim()).map_err(|_| {
                    Error::Invalid(format!("attribute '{}' is not valid base64", field.key))
                })?;
                json!({"DataType": data_type, "BinaryValue": field.value.trim()})
            }
            _ => {
                return Err(Error::Invalid(format!(
                    "attribute '{}': the type is String, Number or Binary",
                    field.key
                )))
            }
        };
        if field.value.is_empty() {
            return Err(Error::Invalid(format!(
                "attribute '{}' has no value; SQS refuses empty ones",
                field.key
            )));
        }
        out.insert(field.key.clone(), value);
    }
    if out.len() > 10 {
        return Err(Error::Invalid(
            "SQS takes at most 10 attributes per message".into(),
        ));
    }
    Ok((!out.is_empty()).then_some(Value::Object(out)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(value: Value) -> MessageSettings {
        serde_json::from_value(value).unwrap()
    }

    fn vars(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    fn kafka(extra: Value) -> MessageSettings {
        let mut base =
            json!({"target": {"kind": "kafka", "cluster_id": "k", "topic": "{{topic}}"}});
        base.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        settings(base)
    }

    #[test]
    fn each_copy_gets_its_number_and_its_own_ids() {
        let s = kafka(json!({
            "key": "{{$guid}}", "count": 2,
            "headers": [{"key": "n", "value": "{{$index}}"}, {"key": "off", "value": "{{nope}}", "enabled": false}]
        }));
        let vars = vars(json!({"topic": "orders"}));
        let body = r#"{"id": {{$index}}}"#;
        let one = resolve(&s, body, &vars, 1).unwrap();
        let two = resolve(&s, body, &vars, 2).unwrap();
        assert_eq!(one.body, br#"{"id": 1}"#);
        assert_eq!(two.body, br#"{"id": 2}"#);
        assert_eq!(two.settings.headers.len(), 1, "a disabled row is not sent");
        assert_eq!(two.settings.headers[0].value, "2");
        assert_ne!(one.settings.key, two.settings.key);
        assert_eq!(one.settings.target.destination(), "orders");
    }

    #[test]
    fn a_variable_without_a_value_is_never_sent() {
        let s = kafka(json!({}));
        let err = resolve(&s, "{}", &Map::new(), 1).unwrap_err().to_string();
        assert!(err.contains("{{topic}}"), "{err}");
        // A field this broker does not read never holds a message back.
        let s = kafka(json!({"group_id": "{{group}}"}));
        assert!(resolve(&s, "{}", &vars(json!({"topic": "t"})), 1).is_ok());
    }

    #[test]
    fn bodies_are_what_they_claim() {
        let vars = vars(json!({"topic": "t"}));
        let s = kafka(json!({}));
        assert!(resolve(&s, "{oops", &vars, 1).is_err());
        assert!(resolve(&s, "", &vars, 1).unwrap().body.is_empty());
        let s = kafka(json!({"body_format": "text"}));
        assert_eq!(resolve(&s, "{oops", &vars, 1).unwrap().body, b"{oops");
        let s = kafka(json!({"body_format": "base64"}));
        assert_eq!(resolve(&s, "AAH/\n", &vars, 1).unwrap().body, [0, 1, 255]);
        assert!(resolve(&s, "***", &vars, 1).is_err());
    }

    #[test]
    fn a_connection_is_picked_not_computed() {
        assert!(check(&kafka(json!({}))).is_ok());
        for target in [
            json!({"kind": "kafka", "topic": "t"}),
            json!({"kind": "kafka", "cluster_id": "{{cluster}}", "topic": "t"}),
        ] {
            assert!(check(&settings(json!({"target": target}))).is_err());
        }
        assert!(check(&kafka(json!({"count": 0}))).is_err());
        assert!(check(&kafka(json!({"count": 101}))).is_err());
    }

    #[test]
    fn a_fifo_queue_needs_a_group() {
        let target = json!({"kind": "sqs", "account_id": "a", "queue_url": "https://sqs/1/a.fifo"});
        let s = settings(json!({"target": target}));
        let err = resolve(&s, "{}", &Map::new(), 1).unwrap_err().to_string();
        assert!(err.contains("group id"), "{err}");
        let s = settings(json!({"target": target, "group_id": "g"}));
        assert!(resolve(&s, "{}", &Map::new(), 1).is_ok());
    }

    #[test]
    fn sqs_attributes_have_types() {
        let s = settings(json!({
            "target": {"kind": "sqs", "account_id": "a", "queue_url": "https://sqs/1/jobs"},
            "headers": [
                {"key": "tenant", "value": "blue"},
                {"key": "retries", "value": "3", "type": "Number"}
            ]
        }));
        let m = resolve(&s, "hi there", &Map::new(), 1);
        assert!(m.is_err(), "the default format is JSON");
        let s = MessageSettings {
            body_format: BodyFormat::Text,
            ..s
        };
        let m = resolve(&s, "hi there", &Map::new(), 1).unwrap();
        assert_eq!(
            sqs_attributes(&m).unwrap().unwrap(),
            json!({
                "tenant": {"DataType": "String", "StringValue": "blue"},
                "retries": {"DataType": "Number", "StringValue": "3"}
            })
        );
    }

    #[test]
    fn amqp_names_are_checked_before_a_connection_is_opened() {
        let s = settings(json!({
            "target": {"kind": "rabbitmq", "connection_id": "r", "routing_key": "q".repeat(256)}
        }));
        assert!(resolve(&s, "{}", &Map::new(), 1).is_err());
        let s = settings(json!({"target": {"kind": "rabbitmq", "connection_id": "r"}}));
        assert!(resolve(&s, "{}", &Map::new(), 1).is_err());
    }
}
