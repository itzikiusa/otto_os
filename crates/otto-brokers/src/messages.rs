//! Producing for another part of Otto (the API client's messages) under the very
//! rules of the `/brokers` routes: the same role or `Database` grant, the same
//! production / read-only guard, the same audit row. The routes call these too,
//! so there is one produce path.

use otto_core::domain::{User, WorkspaceRole};
use otto_core::{Error, Id};
use otto_state::BrokerClusterRow;
use rdkafka::error::RDKafkaErrorCode;

use crate::http::{authorize, guard, BrokersCtx};
use crate::types::{BrokerCluster, ProduceReq, ProduceResp, TestClusterResp};

/// Produce one record as `user`.
pub async fn produce(
    ctx: &dyn BrokersCtx,
    user: &User,
    id: &Id,
    topic: &str,
    req: &ProduceReq,
) -> Result<ProduceResp, Error> {
    let row = authorize(ctx, user, id, WorkspaceRole::Editor).await?;
    guard(&row, req.confirm)?;
    let resp = ctx.brokers().produce(id, topic, req).await?;
    ctx.brokers()
        .audit_write(
            id,
            &user.id,
            "produce",
            serde_json::json!({ "topic": topic }),
        )
        .await;
    Ok(resp)
}

/// The cluster, once `user` may produce to it.
pub async fn writable(
    ctx: &dyn BrokersCtx,
    user: &User,
    id: &Id,
) -> Result<BrokerClusterRow, Error> {
    authorize(ctx, user, id, WorkspaceRole::Editor).await
}

/// The clusters `user` sees in workspace `wid` (the shared library included).
pub async fn clusters(
    ctx: &dyn BrokersCtx,
    user: &User,
    wid: &Id,
) -> Result<Vec<BrokerCluster>, Error> {
    ctx.roles().check(user, wid, WorkspaceRole::Viewer).await?;
    ctx.brokers().list_clusters(wid).await
}

/// Topic names of a cluster, without Kafka's internal ones.
pub async fn topic_names(ctx: &dyn BrokersCtx, user: &User, id: &Id) -> Result<Vec<String>, Error> {
    authorize(ctx, user, id, WorkspaceRole::Viewer).await?;
    let topics = ctx.brokers().list_topics(id).await?;
    Ok(topics
        .into_iter()
        .filter(|t| !t.internal)
        .map(|t| t.name)
        .collect())
}

pub async fn test(ctx: &dyn BrokersCtx, user: &User, id: &Id) -> Result<TestClusterResp, Error> {
    authorize(ctx, user, id, WorkspaceRole::Viewer).await?;
    ctx.brokers().test(id).await
}

/// Answers after which the record is certainly not in the topic.
const REFUSED: &[RDKafkaErrorCode] = &[
    RDKafkaErrorCode::Authentication,
    RDKafkaErrorCode::SaslAuthenticationFailed,
    RDKafkaErrorCode::TopicAuthorizationFailed,
    RDKafkaErrorCode::ClusterAuthorizationFailed,
    RDKafkaErrorCode::PolicyViolation,
    RDKafkaErrorCode::MessageSizeTooLarge,
    RDKafkaErrorCode::InvalidMessage,
    RDKafkaErrorCode::InvalidRecord,
    RDKafkaErrorCode::UnknownTopicOrPartition,
    RDKafkaErrorCode::UnknownTopic,
    RDKafkaErrorCode::UnknownPartition,
    // Told before the leader writes (`…AfterAppend` is the other one).
    RDKafkaErrorCode::NotEnoughReplicas,
];

/// Whether a failed produce is known to have stored nothing. Everything else
/// (no answer in time, a lost connection) may or may not be in the topic.
pub fn certainly_not_stored(error: &Error) -> bool {
    match error {
        Error::Upstream(text) => REFUSED.iter().any(|code| {
            crate::kafka::kafka_headline(*code).is_some_and(|headline| text.contains(headline))
                || text.contains(&format!("{code:?} ("))
        }),
        Error::Internal(_) => false,
        // Refused by Otto before anything reached a broker.
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_clear_refusal_counts_as_not_stored() {
        for text in [
            "kafka: the broker's ACLs deny this principal access to the topic",
            "kafka: Message production error: MessageSizeTooLarge (Broker: Message size too large)",
            "kafka: Message production error: UnknownTopicOrPartition (Broker: Unknown topic)",
            "kafka: Message production error: NotEnoughReplicas (Broker: Not enough in-sync replicas)",
        ] {
            assert!(certainly_not_stored(&Error::Upstream(text.into())), "{text}");
        }
        for text in [
            "kafka: Message production error: MessageTimedOut (Local: Message timed out)",
            "kafka: Message production error: NotEnoughReplicasAfterAppend (Broker: Message(s) \
             written to insufficient number of in-sync replicas)",
            "kafka: the brokers didn't answer in time — check the network or tunnel, then retry",
            "kafka: can't reach the brokers — check the bootstrap servers",
        ] {
            assert!(
                !certainly_not_stored(&Error::Upstream(text.into())),
                "{text}"
            );
        }
        assert!(certainly_not_stored(&Error::Forbidden("prod".into())));
        assert!(!certainly_not_stored(&Error::Internal("join".into())));
    }
}
