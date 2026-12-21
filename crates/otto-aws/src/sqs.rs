//! SQS — list / attributes / peek (View), send / delete-message / purge /
//! redrive (Edit) (§2.3).

use otto_core::{Error, Result};
use otto_state::AwsAccountRow;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::accounts::AwsService;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SqsQueue {
    pub url: String,
    pub name: String,
    pub fifo: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct QueuesResp {
    pub queues: Vec<SqsQueue>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct AttributesResp {
    pub attributes: serde_json::Map<String, Value>,
    pub approx_messages: u64,
    pub approx_not_visible: u64,
    pub approx_delayed: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dlq_target_arn: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SqsMessage {
    pub message_id: String,
    pub receipt_handle: String,
    pub body: String,
    pub attributes: Value,
    pub message_attributes: Value,
    pub md5: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PeekResp {
    pub messages: Vec<SqsMessage>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct QueuesQuery {
    pub prefix: Option<String>,
    pub region: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UrlQuery {
    pub url: String,
    pub region: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PeekReq {
    pub url: String,
    pub max: Option<u8>,
    pub visibility_timeout: Option<u32>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SendReq {
    pub url: String,
    pub body: String,
    pub delay_seconds: Option<u32>,
    pub group_id: Option<String>,
    pub dedup_id: Option<String>,
    pub message_attributes: Option<Value>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SendResp {
    pub message_id: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DeleteMessageReq {
    pub url: String,
    pub receipt_handle: String,
    /// On a PROD account: must equal the queue name ([`check_prod_confirm`]).
    #[serde(default)]
    pub confirm_name: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PurgeReq {
    pub url: String,
    pub confirm_name: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RedriveReq {
    pub rate: Option<u16>,
    pub source_arn: String,
    pub destination_arn: Option<String>,
    /// On a PROD account: must equal the source queue's name.
    #[serde(default)]
    pub confirm_name: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RedriveResp {
    pub task_handle: String,
}

/// `?region=` for the POST routes.
#[derive(Debug, Clone, Deserialize, Default)]
pub struct RegionQuery {
    pub region: Option<String>,
}

// ---------------------------------------------------------------------------
// Pure
// ---------------------------------------------------------------------------

pub fn queue_name(url: &str) -> String {
    url.trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or(url)
        .to_string()
}

pub fn normalize_queues(v: &Value) -> Vec<SqsQueue> {
    v.get("QueueUrls")
        .and_then(|u| u.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|u| u.as_str())
                .map(|url| {
                    let name = queue_name(url);
                    SqsQueue {
                        url: url.to_string(),
                        fifo: name.ends_with(".fifo"),
                        name,
                    }
                })
                .collect()
        })
        .unwrap_or_default()
}

fn attr_u64(m: &serde_json::Map<String, Value>, k: &str) -> u64 {
    m.get(k)
        .and_then(|v| v.as_str())
        .and_then(|s| s.parse().ok())
        .unwrap_or(0)
}

pub fn normalize_attributes(v: &Value) -> AttributesResp {
    let attributes = v
        .get("Attributes")
        .and_then(|a| a.as_object())
        .cloned()
        .unwrap_or_default();
    let dlq_target_arn = attributes
        .get("RedrivePolicy")
        .and_then(|r| r.as_str())
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .and_then(|p| {
            p.get("deadLetterTargetArn")
                .and_then(|a| a.as_str())
                .map(str::to_string)
        });
    AttributesResp {
        approx_messages: attr_u64(&attributes, "ApproximateNumberOfMessages"),
        approx_not_visible: attr_u64(&attributes, "ApproximateNumberOfMessagesNotVisible"),
        approx_delayed: attr_u64(&attributes, "ApproximateNumberOfMessagesDelayed"),
        dlq_target_arn,
        attributes,
    }
}

pub fn normalize_messages(v: &Value) -> Vec<SqsMessage> {
    v.get("Messages")
        .and_then(|m| m.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|m| {
                    let s = |k: &str| m.get(k).and_then(|x| x.as_str()).map(str::to_string);
                    Some(SqsMessage {
                        message_id: s("MessageId")?,
                        receipt_handle: s("ReceiptHandle").unwrap_or_default(),
                        body: s("Body").unwrap_or_default(),
                        attributes: m
                            .get("Attributes")
                            .cloned()
                            .unwrap_or(Value::Object(Default::default())),
                        message_attributes: m
                            .get("MessageAttributes")
                            .cloned()
                            .unwrap_or(Value::Object(Default::default())),
                        md5: s("MD5OfBody"),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

pub fn validate_url(url: &str) -> Result<()> {
    if !(url.starts_with("https://") || url.starts_with("http://"))
        || url.len() > 2048
        || url.chars().any(char::is_whitespace)
    {
        return Err(Error::Invalid("queue url must be an http(s) URL".into()));
    }
    Ok(())
}

pub fn validate_arn(arn: &str) -> Result<()> {
    if !arn.starts_with("arn:") || arn.len() > 2048 || arn.chars().any(char::is_whitespace) {
        return Err(Error::Invalid(format!("invalid ARN '{arn}'")));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Calls
// ---------------------------------------------------------------------------

pub async fn list_queues(
    svc: &AwsService,
    a: &AwsAccountRow,
    q: &QueuesQuery,
) -> Result<QueuesResp> {
    let prefix = q.prefix.clone().unwrap_or_default();
    let native = match svc.native_target(a, q.region.as_deref()).await? {
        Some(t) => crate::native::fallback(
            crate::native::sqs_list_queues(
                &t,
                (!prefix.is_empty()).then_some(prefix.as_str()),
                None,
            )
            .await,
        )?,
        None => None,
    };
    let v = match native {
        Some(v) => {
            svc.touch(a).await;
            v
        }
        None => {
            let mut args = vec!["sqs", "list-queues"];
            if !prefix.is_empty() {
                args.extend(["--queue-name-prefix", prefix.as_str()]);
            }
            svc.run_json(a, q.region.as_deref(), &args).await?
        }
    };
    Ok(QueuesResp {
        queues: normalize_queues(&v),
    })
}

pub async fn attributes(
    svc: &AwsService,
    a: &AwsAccountRow,
    url: &str,
    region: Option<&str>,
) -> Result<AttributesResp> {
    validate_url(url)?;
    let native = match svc.native_target(a, region).await? {
        Some(t) => crate::native::fallback(crate::native::sqs_get_queue_attributes(&t, url).await)?,
        None => None,
    };
    let v = match native {
        Some(v) => {
            svc.touch(a).await;
            v
        }
        None => {
            svc.run_json(
                a,
                region,
                &[
                    "sqs",
                    "get-queue-attributes",
                    "--queue-url",
                    url,
                    "--attribute-names",
                    "All",
                ],
            )
            .await?
        }
    };
    Ok(normalize_attributes(&v))
}

/// The resource operation `/peek` checks: a receive bumps each message's
/// receive count (on a queue with a redrive policy, enough peeks dead-letter
/// it), so its own `sqs_receive` operation is Edit-tier — but it is NOT
/// `sqs_send`: granting peek must not also grant publishing (S6-12).
pub const PEEK_OPERATION: &str = "sqs_receive";

/// `receive-message` argv for a peek. The visibility timeout is ALWAYS 0 —
/// whatever the request carries — so a peek never hides messages from the
/// queue's consumers. It is still not read-only: SQS bumps each received
/// message's `ApproximateReceiveCount`, so the route is Edit-gated.
pub fn peek_args(req: &PeekReq) -> Result<Vec<String>> {
    validate_url(&req.url)?;
    let max = req.max.unwrap_or(10).clamp(1, 10).to_string();
    Ok([
        "sqs",
        "receive-message",
        "--queue-url",
        &req.url,
        "--max-number-of-messages",
        &max,
        "--visibility-timeout",
        "0",
        "--wait-time-seconds",
        "1",
        "--attribute-names",
        "All",
        "--message-attribute-names",
        "All",
    ]
    .map(String::from)
    .to_vec())
}

pub async fn peek(
    svc: &AwsService,
    a: &AwsAccountRow,
    req: &PeekReq,
    region: Option<&str>,
) -> Result<PeekResp> {
    validate_url(&req.url)?;
    let max = req.max.unwrap_or(10).clamp(1, 10);
    let native = match svc.native_target(a, region).await? {
        Some(t) => {
            crate::native::fallback(crate::native::sqs_receive_message(&t, &req.url, max).await)?
        }
        None => None,
    };
    let v = match native {
        Some(v) => {
            svc.touch(a).await;
            v
        }
        None => {
            let args = peek_args(req)?;
            let argv: Vec<&str> = args.iter().map(String::as_str).collect();
            svc.run_json(a, region, &argv).await?
        }
    };
    Ok(PeekResp {
        messages: normalize_messages(&v),
    })
}

pub async fn send(
    svc: &AwsService,
    a: &AwsAccountRow,
    req: &SendReq,
    region: Option<&str>,
) -> Result<SendResp> {
    validate_url(&req.url)?;
    if queue_name(&req.url).ends_with(".fifo") {
        let valid_id =
            |s: &str| !s.is_empty() && s.len() <= 128 && s.bytes().all(|c| c.is_ascii_graphic());
        if !req.group_id.as_deref().is_some_and(valid_id) || req.delay_seconds.is_some() {
            return Err(Error::Invalid("FIFO messages require a group ID (1–128 visible ASCII characters) and cannot set per-message delay.".into()));
        }
        if let Some(d) = &req.dedup_id {
            if !valid_id(d) {
                return Err(Error::Invalid("Invalid FIFO deduplication ID.".into()));
            }
        } else {
            let attrs = attributes(svc, a, &req.url, region).await?;
            if attrs
                .attributes
                .get("ContentBasedDeduplication")
                .and_then(Value::as_str)
                != Some("true")
            {
                return Err(Error::Invalid(
                    "FIFO deduplication ID required unless content-based deduplication is enabled."
                        .into(),
                ));
            }
        }
    }
    if req.body.is_empty() || req.body.len() > 256 * 1024 {
        return Err(Error::Invalid(
            "message body must be 1 byte .. 256 KiB".into(),
        ));
    }
    let delay;
    let group_arg;
    let dedup_arg;
    let attrs_arg;
    let mut args: Vec<&str> = vec![
        "sqs",
        "send-message",
        "--queue-url",
        &req.url,
        "--message-body",
        crate::accounts::STDIN_PARAM,
    ];
    if let Some(d) = req.delay_seconds {
        delay = d.min(900).to_string();
        args.extend(["--delay-seconds", delay.as_str()]);
    }
    if let Some(g) = req.group_id.as_deref().filter(|s| !s.is_empty()) {
        crate::cli::reject_url_param_expansion("message group id", g)?;
        group_arg = format!("--message-group-id={g}");
        args.push(group_arg.as_str());
    }
    if let Some(d) = req.dedup_id.as_deref().filter(|s| !s.is_empty()) {
        crate::cli::reject_url_param_expansion("message deduplication id", d)?;
        dedup_arg = format!("--message-deduplication-id={d}");
        args.push(dedup_arg.as_str());
    }
    if let Some(ma) = &req.message_attributes {
        if ma.as_object().map(|o| !o.is_empty()).unwrap_or(false) {
            let attrs = ma.to_string();
            crate::cli::reject_url_param_expansion("message attributes", &attrs)?;
            attrs_arg = format!("--message-attributes={attrs}");
            args.push(attrs_arg.as_str());
        }
    }
    // The body goes through stdin, never argv (`ps` shows argv).
    let v = svc
        .run_json_stdin(a, region, &args, req.body.as_bytes())
        .await?;
    let message_id = v
        .get("MessageId")
        .and_then(|m| m.as_str())
        .ok_or_else(|| Error::Upstream("send-message returned no MessageId".into()))?
        .to_string();
    Ok(SendResp { message_id })
}

pub async fn delete_message(
    svc: &AwsService,
    a: &AwsAccountRow,
    req: &DeleteMessageReq,
    region: Option<&str>,
) -> Result<()> {
    validate_url(&req.url)?;
    if req.receipt_handle.is_empty() {
        return Err(Error::Invalid("receipt_handle is required".into()));
    }
    check_prod_confirm(
        a.environment,
        req.confirm_name.as_deref(),
        &queue_name(&req.url),
        "delete a message",
    )?;
    svc.run(
        a,
        region,
        &[
            "sqs",
            "delete-message",
            "--queue-url",
            &req.url,
            "--receipt-handle",
            &req.receipt_handle,
        ],
    )
    .await?;
    Ok(())
}

/// On a PROD account deleting a message or starting a redrive needs
/// `confirm_name ==` the queue name, given by a person (an agent credential's
/// confirm is refused, see [`crate::access::refuse_agent_confirm`]). Other
/// accounts need neither.
pub fn check_prod_confirm(
    env: otto_core::domain::Environment,
    confirm_name: Option<&str>,
    name: &str,
    what: &str,
) -> Result<()> {
    if env != otto_core::domain::Environment::Prod {
        return Ok(());
    }
    if confirm_name.map(str::trim) != Some(name) {
        return Err(Error::Invalid(format!(
            "this is a production account — confirm_name must equal the queue name '{name}' to \
             {what}"
        )));
    }
    crate::access::refuse_agent_confirm(&format!("{what} on queue {name}"))
}

/// A purge needs `confirm_name ==` the queue name, given by a person (an
/// agent credential's confirm is refused, see
/// [`crate::access::refuse_agent_confirm`]).
pub fn check_purge_confirm(req: &PurgeReq) -> Result<()> {
    validate_url(&req.url)?;
    let name = queue_name(&req.url);
    if req.confirm_name != name {
        return Err(Error::Invalid(format!(
            "confirm_name must equal the queue name '{name}'"
        )));
    }
    crate::access::refuse_agent_confirm(&format!("purging queue {name}"))
}

pub async fn purge(
    svc: &AwsService,
    a: &AwsAccountRow,
    req: &PurgeReq,
    region: Option<&str>,
) -> Result<()> {
    check_purge_confirm(req)?;
    svc.run(a, region, &["sqs", "purge-queue", "--queue-url", &req.url])
        .await?;
    Ok(())
}

pub async fn redrive(
    svc: &AwsService,
    a: &AwsAccountRow,
    req: &RedriveReq,
    region: Option<&str>,
) -> Result<RedriveResp> {
    validate_arn(&req.source_arn)?;
    let source = req.source_arn.rsplit(':').next().unwrap_or_default();
    check_prod_confirm(
        a.environment,
        req.confirm_name.as_deref(),
        source,
        "redrive",
    )?;
    let rate = req.rate.map(|n| n.to_string());
    if req.rate.is_some_and(|n| !(1..=500).contains(&n)) {
        return Err(Error::Invalid(
            "Choose a redrive rate from 1 to 500 messages per second.".into(),
        ));
    }
    let mut args = vec![
        "sqs",
        "start-message-move-task",
        "--source-arn",
        req.source_arn.as_str(),
    ];
    if let Some(rate) = &rate {
        args.extend(["--max-number-of-messages-per-second", rate]);
    }
    if let Some(d) = req.destination_arn.as_deref().filter(|s| !s.is_empty()) {
        validate_arn(d)?;
        args.extend(["--destination-arn", d]);
    }
    let v = svc.run_json(a, region, &args).await?;
    let task_handle = v
        .get("TaskHandle")
        .and_then(|t| t.as_str())
        .ok_or_else(|| Error::Upstream("start-message-move-task returned no TaskHandle".into()))?
        .to_string();
    Ok(RedriveResp { task_handle })
}

#[derive(Deserialize)]
pub struct MoveQuery {
    pub source_arn: String,
    pub region: Option<String>,
}

#[derive(Deserialize)]
pub struct StopReq {
    pub source_arn: String,
    pub task_handle: String,
    pub confirm_name: Option<String>,
}

#[derive(Serialize)]
pub struct Move {
    pub status: String,
    pub task_handle: Option<String>,
    pub moved: Option<u64>,
    pub total: Option<u64>,
    pub started_ms: Option<u64>,
    pub destination: Option<String>,
    pub failure: Option<String>,
}

pub async fn moves(
    svc: &AwsService,
    a: &AwsAccountRow,
    source: &str,
    region: Option<&str>,
) -> Result<Vec<Move>> {
    validate_arn(source)?;
    let v = svc
        .run_json(
            a,
            region,
            &[
                "sqs",
                "list-message-move-tasks",
                "--source-arn",
                source,
                "--max-results",
                "10",
            ],
        )
        .await?;
    Ok(v["Results"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["SourceArn"].as_str() == Some(source))
        .map(|m| {
            let string = |k: &str| m[k].as_str().map(str::to_owned);
            Move {
                status: string("Status").unwrap_or_else(|| "UNKNOWN".into()),
                task_handle: string("TaskHandle"),
                moved: m["ApproximateNumberOfMessagesMoved"].as_u64(),
                total: m["ApproximateNumberOfMessagesToMove"].as_u64(),
                started_ms: m["StartedTimestamp"].as_u64(),
                destination: string("DestinationArn"),
                failure: string("FailureReason"),
            }
        })
        .collect())
}

pub async fn stop(
    svc: &AwsService,
    a: &AwsAccountRow,
    req: &StopReq,
    region: Option<&str>,
) -> Result<Option<u64>> {
    let name = req.source_arn.rsplit(':').next().unwrap_or_default();
    check_prod_confirm(
        a.environment,
        req.confirm_name.as_deref(),
        name,
        "stop redrive",
    )?;
    let tasks = moves(svc, a, &req.source_arn, region).await?;
    if !tasks
        .iter()
        .any(|m| m.status == "RUNNING" && m.task_handle.as_ref() == Some(&req.task_handle))
    {
        return Err(Error::Conflict(
            "This queue has no matching active redrive. Refresh task status.".into(),
        ));
    }
    crate::cli::reject_url_param_expansion("redrive handle", &req.task_handle)?;
    let handle = format!("--task-handle={}", req.task_handle);
    let v = svc
        .run_json(a, region, &["sqs", "cancel-message-move-task", &handle])
        .await?;
    Ok(v["ApproximateNumberOfMessagesMoved"].as_u64())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// S6-304: an agent credential's correct purge confirm is refused; a
    /// person's is accepted.
    #[tokio::test]
    async fn an_agent_credential_cannot_confirm_a_purge() {
        use otto_core::auth::{with_request_credential, RequestCredential};
        let req = PurgeReq {
            url: "https://sqs.eu-west-1.amazonaws.com/123456789012/orders".into(),
            confirm_name: "orders".into(),
        };
        let agent = RequestCredential {
            agent: true,
            root_withheld: false,
        };
        let refused = with_request_credential(agent, async { check_purge_confirm(&req) }).await;
        assert!(matches!(refused, Err(Error::Forbidden(_))), "{refused:?}");
        let person = RequestCredential::default();
        let ok = with_request_credential(person, async { check_purge_confirm(&req) }).await;
        assert!(ok.is_ok(), "{ok:?}");
    }

    /// Delete-message / redrive on prod: a person's typed queue name passes,
    /// an agent credential's is refused, and off prod nothing is asked.
    #[tokio::test]
    async fn prod_message_delete_and_redrive_need_a_persons_confirm() {
        use otto_core::auth::{with_request_credential, RequestCredential};
        use otto_core::domain::Environment;
        let agent = RequestCredential {
            agent: true,
            root_withheld: false,
        };
        let person = RequestCredential::default();
        let check = |cred: RequestCredential, env: Environment, confirm: Option<&'static str>| {
            with_request_credential(cred, async move {
                check_prod_confirm(env, confirm, "orders", "redrive")
            })
        };
        let refused = check(agent, Environment::Prod, Some("orders")).await;
        assert!(matches!(refused, Err(Error::Forbidden(_))), "{refused:?}");
        assert!(check(person, Environment::Prod, Some("orders"))
            .await
            .is_ok());
        let missing = check(person, Environment::Prod, None).await;
        assert!(matches!(missing, Err(Error::Invalid(_))), "{missing:?}");
        assert!(check(agent, Environment::Dev, None).await.is_ok());
    }

    #[test]
    fn peek_pins_visibility_timeout_to_zero() {
        let req = PeekReq {
            url: "https://sqs.eu-west-1.amazonaws.com/123456789012/orders".into(),
            max: Some(99),
            // A caller asking to hide the messages for 12 h is ignored.
            visibility_timeout: Some(43_200),
        };
        let a = peek_args(&req).unwrap();
        let at = |flag: &str| a[a.iter().position(|x| x == flag).unwrap() + 1].clone();
        assert_eq!(at("--visibility-timeout"), "0");
        assert_eq!(at("--max-number-of-messages"), "10");
        assert_eq!(a.iter().filter(|x| *x == "--visibility-timeout").count(), 1);
    }

    #[test]
    fn queues_normalize() {
        let v: Value = serde_json::from_str(
            r#"{"QueueUrls": ["https://sqs.eu-west-1.amazonaws.com/123456789012/orders", "https://sqs.eu-west-1.amazonaws.com/123456789012/orders-dlq.fifo"]}"#,
        )
        .unwrap();
        let q = normalize_queues(&v);
        assert_eq!(q[0].name, "orders");
        assert!(!q[0].fifo);
        assert_eq!(q[1].name, "orders-dlq.fifo");
        assert!(q[1].fifo);
        // Empty account: the CLI prints nothing / `{}`.
        assert!(normalize_queues(&Value::Null).is_empty());
    }

    #[test]
    fn attributes_normalize_with_redrive_policy() {
        let v: Value = serde_json::from_str(
            r#"{"Attributes": {"QueueArn": "arn:aws:sqs:eu-west-1:123456789012:orders", "ApproximateNumberOfMessages": "12", "ApproximateNumberOfMessagesNotVisible": "3", "ApproximateNumberOfMessagesDelayed": "0", "RedrivePolicy": "{\"deadLetterTargetArn\":\"arn:aws:sqs:eu-west-1:123456789012:orders-dlq\",\"maxReceiveCount\":5}", "VisibilityTimeout": "30"}}"#,
        )
        .unwrap();
        let a = normalize_attributes(&v);
        assert_eq!(a.approx_messages, 12);
        assert_eq!(a.approx_not_visible, 3);
        assert_eq!(a.approx_delayed, 0);
        assert_eq!(
            a.dlq_target_arn.as_deref(),
            Some("arn:aws:sqs:eu-west-1:123456789012:orders-dlq")
        );
        assert_eq!(a.attributes["VisibilityTimeout"], "30");
    }

    #[test]
    fn messages_normalize() {
        let v: Value = serde_json::from_str(
            r#"{"Messages": [{"MessageId": "m1", "ReceiptHandle": "rh", "MD5OfBody": "d41d8", "Body": "{\"a\":1}", "Attributes": {"SentTimestamp": "1700000000000"}, "MessageAttributes": {"k": {"StringValue": "v", "DataType": "String"}}}]}"#,
        )
        .unwrap();
        let m = normalize_messages(&v);
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].message_id, "m1");
        assert_eq!(m[0].body, "{\"a\":1}");
        assert_eq!(m[0].attributes["SentTimestamp"], "1700000000000");
        assert_eq!(m[0].message_attributes["k"]["StringValue"], "v");
        assert!(normalize_messages(&serde_json::json!({})).is_empty());
    }

    #[test]
    fn validators() {
        assert!(validate_url("https://sqs.us-east-1.amazonaws.com/1/q").is_ok());
        assert!(validate_url("sqs.us-east-1.amazonaws.com/1/q").is_err());
        assert!(validate_url("https://x y").is_err());
        assert!(validate_arn("arn:aws:sqs:us-east-1:1:q").is_ok());
        assert!(validate_arn("q").is_err());
        assert_eq!(queue_name("https://sqs.us-east-1.amazonaws.com/1/q/"), "q");
    }
}
