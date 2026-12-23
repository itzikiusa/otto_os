//! RabbitMQ over AMQP 0-9-1: publisher confirms on, one message at a time, and
//! `mandatory` returns joined to the confirm they belong to. The broker sends
//! the return before the confirm, so a message no queue took is never reported
//! as delivered.

use amqprs::callbacks::{ChannelCallback, ConnectionCallback};
use amqprs::channel::{BasicPublishArguments, Channel, ConfirmSelectArguments};
use amqprs::connection::{Connection, OpenConnectionArguments};
use amqprs::tls::TlsAdaptor;
use amqprs::{
    Ack, BasicProperties, Cancel, Close, CloseChannel, FieldName, FieldTable, FieldValue, LongStr,
    Nack, Return,
};
use async_trait::async_trait;
use otto_core::{Error, Result};
use tokio::sync::mpsc;
use tokio::time::{timeout, Duration, Instant};

use crate::dial::{Dialed, Endpoint, CONFIRM_TIMEOUT, CONNECT_TIMEOUT};
use crate::reason;
use crate::resolve::Outgoing;
use crate::types::{BodyFormat, Delivery, MessageTarget, Outcome};

const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);

/// What the broker said, in the order it said it.
#[derive(Debug)]
enum Said {
    Ack {
        tag: u64,
        multiple: bool,
    },
    Nack,
    Returned {
        code: u16,
        text: String,
    },
    /// The broker closed the channel or connection and said why.
    Closed {
        code: u16,
        text: String,
    },
}

struct Listener(mpsc::UnboundedSender<Said>);

#[async_trait]
impl ChannelCallback for Listener {
    async fn close(
        &mut self,
        _: &Channel,
        close: CloseChannel,
    ) -> std::result::Result<(), amqprs::error::Error> {
        let _ = self.0.send(Said::Closed {
            code: close.reply_code(),
            text: close.reply_text().clone(),
        });
        Ok(())
    }

    async fn cancel(
        &mut self,
        _: &Channel,
        _: Cancel,
    ) -> std::result::Result<(), amqprs::error::Error> {
        Ok(())
    }

    async fn flow(
        &mut self,
        _: &Channel,
        active: bool,
    ) -> std::result::Result<bool, amqprs::error::Error> {
        Ok(active)
    }

    async fn publish_ack(&mut self, _: &Channel, ack: Ack) {
        let _ = self.0.send(Said::Ack {
            tag: ack.delivery_tag(),
            multiple: ack.mutiple(),
        });
    }

    async fn publish_nack(&mut self, _: &Channel, _: Nack) {
        let _ = self.0.send(Said::Nack);
    }

    async fn publish_return(&mut self, _: &Channel, ret: Return, _: BasicProperties, _: Vec<u8>) {
        let _ = self.0.send(Said::Returned {
            code: ret.reply_code(),
            text: ret.reply_text().clone(),
        });
    }
}

#[async_trait]
impl ConnectionCallback for Listener {
    async fn close(
        &mut self,
        _: &Connection,
        close: Close,
    ) -> std::result::Result<(), amqprs::error::Error> {
        let _ = self.0.send(Said::Closed {
            code: close.reply_code(),
            text: close.reply_text().clone(),
        });
        Ok(())
    }

    async fn blocked(&mut self, _: &Connection, _: String) {}
    async fn unblocked(&mut self, _: &Connection) {}
    async fn secret_updated(&mut self, _: &Connection) {}
}

/// An open channel in confirm mode.
pub struct RabbitSender {
    connection: Connection,
    channel: Channel,
    said: mpsc::UnboundedReceiver<Said>,
    published: u64,
    _dialed: Dialed,
}

/// Connect and sign in. Nothing has been sent when this fails.
pub async fn open(dialed: Dialed, endpoint: &Endpoint) -> Result<RabbitSender> {
    let f = &endpoint.fields;
    let vhost = if f.vhost.is_empty() { "/" } else { &f.vhost };
    let host = match dialed.addr.ip() {
        std::net::IpAddr::V6(ip) => format!("[{ip}]"),
        ip => ip.to_string(),
    };
    let mut args =
        OpenConnectionArguments::new(&host, dialed.addr.port(), &f.username, &endpoint.password);
    args.virtual_host(vhost).connection_name("Otto API client");
    if let Some((connector, name)) = &dialed.tls {
        args.tls_adaptor(TlsAdaptor::new(connector.clone(), name.clone()));
    }
    let args = args.finish();
    let attempt = async {
        let connection = Connection::open(&args).await?;
        let (tx, said) = mpsc::unbounded_channel();
        connection.register_callback(Listener(tx.clone())).await?;
        let channel = connection.open_channel(None).await?;
        channel.register_callback(Listener(tx)).await?;
        channel
            .confirm_select(ConfirmSelectArguments::default())
            .await?;
        Ok::<_, amqprs::error::Error>((connection, channel, said))
    };
    let error = match timeout(CONNECT_TIMEOUT, attempt).await {
        Ok(Ok((connection, channel, said))) => {
            return Ok(RabbitSender {
                connection,
                channel,
                said,
                published: 0,
                _dialed: dialed,
            })
        }
        Ok(Err(e)) => explain_open(&e.to_string(), vhost, f.tls),
        Err(_) => "no answer in time: check the port and whether the broker expects TLS".into(),
    };
    Err(Error::Upstream(dialed.explain(error).await))
}

/// RabbitMQ just hangs up on a wrong password or an unknown virtual host.
fn explain_open(error: &str, vhost: &str, tls: bool) -> String {
    let lower = error.to_ascii_lowercase();
    if lower.contains("shutdown") || lower.contains("connection reset") {
        let tls = if tls {
            ""
        } else {
            ", and whether the broker expects TLS on this port"
        };
        return format!(
            "the broker closed the connection at sign-in: check the user, the password and that \
             the user may use the virtual host '{vhost}'{tls}"
        );
    }
    format!("can't open the connection: {error}")
}

/// AMQP field names and values of the message's headers.
fn headers(m: &Outgoing) -> Result<Option<FieldTable>> {
    let mut table = FieldTable::new();
    let mut any = false;
    for field in m.headers() {
        let too_long = |_| Error::Invalid(format!("the header '{}' is too long", field.key));
        let name = FieldName::try_from(field.key.as_str()).map_err(too_long)?;
        let value = LongStr::try_from(field.value.as_str()).map_err(too_long)?;
        table.insert(name, FieldValue::S(value));
        any = true;
    }
    Ok(any.then_some(table))
}

fn properties(m: &Outgoing) -> Result<BasicProperties> {
    let s = &m.settings;
    let mut p = BasicProperties::default();
    let content_type = if s.content_type.is_empty() {
        match s.body_format {
            BodyFormat::Json => "application/json",
            BodyFormat::Text => "text/plain",
            BodyFormat::Base64 => "application/octet-stream",
        }
    } else {
        &s.content_type
    };
    p.with_content_type(content_type);
    p.with_persistence(s.persistent);
    if let Some(table) = headers(m)? {
        p.with_headers(table);
    }
    if let Some(priority) = s.priority {
        p.with_priority(priority);
    }
    if let Some(ttl) = s.ttl_ms.filter(|ttl| *ttl > 0) {
        p.with_expiration(&ttl.to_string());
    }
    if !s.correlation_id.is_empty() {
        p.with_correlation_id(&s.correlation_id);
    }
    if !s.reply_to.is_empty() {
        p.with_reply_to(&s.reply_to);
    }
    if !s.message_type.is_empty() {
        p.with_message_type(&s.message_type);
    }
    if !s.message_id.is_empty() {
        p.with_message_id(&s.message_id);
    }
    Ok(p.finish())
}

#[async_trait]
impl crate::Sender for RabbitSender {
    async fn deliver(&mut self, m: &Outgoing) -> Delivery {
        let MessageTarget::Rabbitmq {
            exchange,
            routing_key,
            ..
        } = &m.settings.target
        else {
            return Delivery::with(Outcome::NotSent, "not a RabbitMQ message");
        };
        let properties = match properties(m) {
            Ok(p) => p,
            Err(e) => return Delivery::with(Outcome::NotSent, reason(&e)),
        };
        if !self.connection.is_open() {
            return Delivery::with(Outcome::NotSent, "the connection to the broker is gone");
        }
        let mut args = BasicPublishArguments::new(exchange, routing_key);
        args.mandatory(m.settings.mandatory);
        let sent = self
            .channel
            .basic_publish(properties, m.body.clone(), args.finish())
            .await;
        if sent.is_err() {
            // The writer was already gone, so no byte of it was written.
            return Delivery::with(Outcome::NotSent, "the connection to the broker is gone");
        }
        self.published += 1;
        self.answer().await
    }

    async fn close(self: Box<Self>) {
        let this = *self;
        let _ = timeout(CLOSE_TIMEOUT, async {
            let _ = this.channel.close().await;
            let _ = this.connection.close().await;
        })
        .await;
    }
}

impl RabbitSender {
    /// Wait for the broker's word on the message just published.
    async fn answer(&mut self) -> Delivery {
        let deadline = Instant::now() + CONFIRM_TIMEOUT;
        let mut returned: Option<String> = None;
        loop {
            let connection = &self.connection;
            let next = tokio::select! {
                // Everything said is read before a lost connection counts.
                biased;
                said = self.said.recv() => said,
                // A confirm read off the wire just before may still be on its
                // way here; the channel then ends with `None`.
                _ = connection.listen_network_io_failure() => {
                    timeout(CLOSE_TIMEOUT, self.said.recv()).await.ok().flatten()
                }
                _ = tokio::time::sleep_until(deadline) => {
                    return Delivery::with(
                        Outcome::Unknown,
                        "RabbitMQ did not confirm in time: the message may or may not have \
                         arrived. Look at the queue before sending it again",
                    );
                }
            };
            match next {
                Some(Said::Ack { tag, multiple }) => {
                    if tag != self.published && !(multiple && tag > self.published) {
                        continue;
                    }
                    let mut delivery = match returned {
                        Some(why) => Delivery::with(Outcome::Returned, why),
                        None => Delivery::new(Outcome::Confirmed),
                    };
                    delivery.confirm = Some(self.published);
                    return delivery;
                }
                Some(Said::Nack) => {
                    return Delivery::with(
                        Outcome::Rejected,
                        "RabbitMQ refused the message (nack): the queue may be full or unavailable",
                    )
                }
                Some(Said::Returned { code, text }) => {
                    returned = Some(format!(
                        "no queue took the message, RabbitMQ gave it back ({code} {text})"
                    ));
                }
                Some(Said::Closed { code, text }) => return closed(code, &text),
                None => {
                    return Delivery::with(
                        Outcome::Unknown,
                        "the connection broke before RabbitMQ confirmed: the message may or may \
                         not have arrived. Look at the queue before sending it again",
                    )
                }
            }
        }
    }
}

/// RabbitMQ closes the channel instead of confirming: a missing exchange, no
/// permission, a bad property. Those were not routed. Closing the connection
/// for its own reasons (a restart, memory) says nothing about the message.
fn closed(code: u16, text: &str) -> Delivery {
    match code {
        403 | 404 | 406 | 311 | 501 | 502 | 505 | 540 => Delivery::with(
            Outcome::Rejected,
            format!("RabbitMQ refused it: {text} ({code})"),
        ),
        _ => Delivery::with(
            Outcome::Unknown,
            format!(
                "RabbitMQ closed the connection ({code} {text}) without confirming: the message \
                 may or may not have arrived"
            ),
        ),
    }
}
