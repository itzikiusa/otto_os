//! The clusters of Message Brokers and the AWS accounts, as messages use them:
//! the produce and send paths of `otto_brokers::messages` and
//! `otto_aws::messages`, which apply those pages' access rules, guards and
//! audit.

use std::sync::Arc;

use base64::Engine as _;
use otto_aws::{AwsAccount, AwsCtx};
use otto_brokers::BrokersCtx;
use otto_core::domain::{Capability, Environment, Feature, User};
use otto_core::{Id, Result};
use otto_state::{DbPool, GrantsRepo};

use crate::types::{Destination, TestConnectionResp};
use crate::{KafkaRecord, SendFailure, SharedConnection, SqsMessage};

/// The `/brokers` routes sit behind this grant; a message's own route sits
/// behind the API client's.
async fn may_use_brokers(pool: DbPool, user: &User, need: Capability) -> Result<()> {
    GrantsRepo::new(pool)
        .check_global(
            user,
            Feature::Database,
            need,
            "Kafka clusters need access to Message Brokers",
        )
        .await
}

pub(crate) async fn kafka_clusters(
    ctx: &dyn BrokersCtx,
    pool: DbPool,
    user: &User,
    wid: &Id,
) -> Result<Vec<SharedConnection>> {
    may_use_brokers(pool, user, Capability::View).await?;
    let clusters = otto_brokers::messages::clusters(ctx, user, wid).await?;
    Ok(clusters
        .into_iter()
        .map(|c| SharedConnection {
            id: c.id,
            name: c.name,
            environment: c.environment,
            read_only: c.read_only,
            summary: c.bootstrap_servers,
            region: None,
        })
        .collect())
}

pub(crate) async fn kafka_cluster(
    ctx: &dyn BrokersCtx,
    pool: DbPool,
    user: &User,
    id: &Id,
) -> Result<SharedConnection> {
    may_use_brokers(pool, user, Capability::Edit).await?;
    let row = otto_brokers::messages::writable(ctx, user, id).await?;
    Ok(SharedConnection {
        id: row.id,
        name: row.name,
        // One this build does not know must not lose its guard.
        environment: Environment::parse(&row.environment).unwrap_or(Environment::Prod),
        read_only: row.read_only,
        summary: row.bootstrap_servers,
        region: None,
    })
}

pub(crate) async fn kafka_topics(
    ctx: &dyn BrokersCtx,
    pool: DbPool,
    user: &User,
    id: &Id,
) -> Result<Vec<Destination>> {
    may_use_brokers(pool, user, Capability::View).await?;
    let topics = otto_brokers::messages::topic_names(ctx, user, id).await?;
    Ok(topics
        .into_iter()
        .map(|name| Destination {
            value: name.clone(),
            label: name,
            fifo: false,
        })
        .collect())
}

pub(crate) async fn kafka_test(
    ctx: &dyn BrokersCtx,
    pool: DbPool,
    user: &User,
    id: &Id,
) -> Result<TestConnectionResp> {
    may_use_brokers(pool, user, Capability::View).await?;
    let result = otto_brokers::messages::test(ctx, user, id).await?;
    Ok(TestConnectionResp {
        ok: result.ok,
        message: result.message,
        latency_ms: result.latency_ms as i64,
    })
}

pub(crate) async fn kafka_produce(
    ctx: &dyn BrokersCtx,
    pool: DbPool,
    user: &User,
    id: &Id,
    record: KafkaRecord,
    confirmed: bool,
) -> std::result::Result<(i32, i64), SendFailure> {
    may_use_brokers(pool, user, Capability::Edit)
        .await
        .map_err(|error| SendFailure {
            error,
            certain: true,
        })?;
    let req = otto_brokers::types::ProduceReq {
        partition: record.partition,
        key: record.key,
        value: base64::engine::general_purpose::STANDARD.encode(&record.value),
        headers: record
            .headers
            .into_iter()
            .map(|(key, value)| otto_brokers::types::MessageHeader { key, value })
            .collect(),
        key_base64: false,
        value_base64: true,
        confirm: confirmed,
        // A send nobody answered is reported as unknown, so it must not be
        // repeated below this either.
        single_attempt: true,
    };
    otto_brokers::messages::produce(ctx, user, id, &record.topic, &req)
        .await
        .map(|done| (done.partition, done.offset))
        .map_err(|error| SendFailure {
            certain: otto_brokers::messages::certainly_not_stored(&error),
            error,
        })
}

fn account(account: AwsAccount) -> SharedConnection {
    SharedConnection {
        id: account.id,
        name: account.name,
        environment: account.environment,
        read_only: false,
        summary: account.region.clone(),
        region: Some(account.region),
    }
}

pub(crate) async fn aws_accounts(
    ctx: Arc<dyn AwsCtx>,
    user: &User,
) -> Result<Vec<SharedConnection>> {
    let accounts = otto_aws::messages::accounts(&ctx, user).await?;
    Ok(accounts.into_iter().map(account).collect())
}

pub(crate) async fn aws_account(
    ctx: Arc<dyn AwsCtx>,
    user: &User,
    id: &Id,
) -> Result<SharedConnection> {
    otto_aws::messages::sendable(&ctx, user, id)
        .await
        .map(account)
}

pub(crate) async fn sqs_queues(
    ctx: Arc<dyn AwsCtx>,
    user: &User,
    id: &Id,
    region: Option<&str>,
) -> Result<Vec<Destination>> {
    let query = otto_aws::sqs::QueuesQuery {
        prefix: None,
        region: region.map(str::to_string),
    };
    let found = otto_aws::messages::queues(&ctx, user, id, &query).await?;
    Ok(found
        .queues
        .into_iter()
        .map(|q| Destination {
            value: q.url,
            label: q.name,
            fifo: q.fifo,
        })
        .collect())
}

pub(crate) async fn aws_test(
    ctx: Arc<dyn AwsCtx>,
    user: &User,
    id: &Id,
) -> Result<TestConnectionResp> {
    let result = otto_aws::messages::test(&ctx, user, id).await?;
    Ok(TestConnectionResp {
        ok: result.ok,
        message: result.message,
        latency_ms: result.latency_ms as i64,
    })
}

pub(crate) async fn sqs_send(
    ctx: Arc<dyn AwsCtx>,
    user: &User,
    id: &Id,
    message: SqsMessage,
) -> std::result::Result<String, SendFailure> {
    let req = otto_aws::sqs::SendReq {
        url: message.queue_url,
        body: message.body,
        delay_seconds: message.delay_seconds,
        group_id: message.group_id,
        dedup_id: message.dedup_id,
        message_attributes: message.attributes,
    };
    otto_aws::messages::send(&ctx, user, id, message.region.as_deref(), &req)
        .await
        .map(|sent| sent.message_id)
        .map_err(|error| SendFailure {
            certain: otto_aws::messages::certainly_not_queued(&error),
            error,
        })
}
