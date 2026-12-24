//! Kafka and SQS: the sends themselves belong to Message Brokers and the AWS
//! console; this hands a message to them.

use std::sync::Arc;

use async_trait::async_trait;
use otto_core::domain::User;

use crate::resolve::{partition, sqs_attributes, Outgoing};
use crate::types::{Delivery, MessageTarget, Outcome};
use crate::{reason, KafkaRecord, MessagingCtx, SendFailure, Sender, SqsMessage};

pub struct KafkaSender {
    pub ctx: Arc<dyn MessagingCtx>,
    pub user: User,
    pub confirmed: bool,
}

pub struct SqsSender {
    pub ctx: Arc<dyn MessagingCtx>,
    pub user: User,
}

fn failed(broker: &str, failure: SendFailure) -> Delivery {
    let text = reason(&failure.error);
    if failure.certain {
        Delivery::with(Outcome::Rejected, text)
    } else {
        Delivery::with(
            Outcome::Unknown,
            format!(
                // The brokers page advises a retry; here that is a second message.
                "{}. {broker} did not confirm, so the message may or may not have arrived. \
                 Look there before sending it again",
                text.trim_end_matches(", then retry")
            ),
        )
    }
}

fn given(text: &str) -> Option<String> {
    (!text.is_empty()).then(|| text.to_string())
}

#[async_trait]
impl Sender for KafkaSender {
    async fn deliver(&mut self, m: &Outgoing) -> Delivery {
        let MessageTarget::Kafka { cluster_id, topic } = &m.settings.target else {
            return Delivery::with(Outcome::NotSent, "not a Kafka message");
        };
        let partition = match partition(&m.settings.partition) {
            Ok(partition) => partition,
            Err(e) => return Delivery::with(Outcome::NotSent, reason(&e)),
        };
        let record = KafkaRecord {
            topic: topic.clone(),
            partition,
            key: given(&m.settings.key),
            value: m.body.clone(),
            headers: m
                .headers()
                .map(|h| (h.key.clone(), h.value.clone()))
                .collect(),
        };
        match self
            .ctx
            .kafka_produce(&self.user, cluster_id, record, self.confirmed)
            .await
        {
            Ok((partition, offset)) => Delivery {
                partition: Some(partition),
                offset: Some(offset),
                ..Delivery::new(Outcome::Confirmed)
            },
            Err(failure) => failed("Kafka", failure),
        }
    }

    async fn close(self: Box<Self>) {}
}

#[async_trait]
impl Sender for SqsSender {
    async fn deliver(&mut self, m: &Outgoing) -> Delivery {
        let MessageTarget::Sqs {
            account_id,
            region,
            queue_url,
        } = &m.settings.target
        else {
            return Delivery::with(Outcome::NotSent, "not an SQS message");
        };
        let (body, attributes) = match (m.text(), sqs_attributes(m)) {
            (Ok(body), Ok(attributes)) => (body.to_string(), attributes),
            (Err(e), _) | (_, Err(e)) => return Delivery::with(Outcome::NotSent, reason(&e)),
        };
        let message = SqsMessage {
            queue_url: queue_url.clone(),
            region: given(region),
            body,
            delay_seconds: m.settings.delay_seconds.filter(|d| *d > 0),
            group_id: given(&m.settings.group_id),
            dedup_id: given(&m.settings.dedup_id),
            attributes,
        };
        match self.ctx.sqs_send(&self.user, account_id, message).await {
            Ok(id) => Delivery {
                message_id: Some(id),
                ..Delivery::new(Outcome::Confirmed)
            },
            Err(failure) => failed("SQS", failure),
        }
    }

    async fn close(self: Box<Self>) {}
}
