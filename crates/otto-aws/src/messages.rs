//! SQS sends for another part of Otto (the API client's messages) under the very
//! rules of the `/aws` routes: the same account access, the same audit rows. The
//! routes call these too, so there is one send path.

use std::sync::Arc;

use otto_core::domain::User;
use otto_core::{Error, Id, Result};

use crate::{sqs, AwsAccount, AwsCtx, AwsService, AwsTestResp};

/// Send one message as `user` (`sqs_send`, audited with its outcome).
pub async fn send(
    ctx: &Arc<dyn AwsCtx>,
    user: &User,
    id: &Id,
    region: Option<&str>,
    req: &sqs::SendReq,
) -> Result<sqs::SendResp> {
    crate::access::check(&ctx.pool(), user, id, "sqs_send", None).await?;
    let svc = AwsService::from_ctx(ctx);
    let a = svc.get_row(id).await?;
    let result = sqs::send(&svc, &a, req, region).await;
    let message_id = result.as_ref().ok().map(|r| r.message_id.clone());
    crate::http::audit_outcome(
        ctx,
        &user.id,
        "aws.sqs.send",
        req.url.clone(),
        serde_json::json!({ "account_id": id, "message_id": message_id, "bytes": req.body.len() }),
        &result,
    )
    .await;
    result
}

/// The queues of an account in one region (`sqs_view`).
pub async fn queues(
    ctx: &Arc<dyn AwsCtx>,
    user: &User,
    id: &Id,
    q: &sqs::QueuesQuery,
) -> Result<sqs::QueuesResp> {
    crate::access::check(&ctx.pool(), user, id, "sqs_view", None).await?;
    let svc = AwsService::from_ctx(ctx);
    let a = svc.get_row(id).await?;
    sqs::list_queues(&svc, &a, q).await
}

/// The account's name and environment, once `user` may send with it.
pub async fn sendable(ctx: &Arc<dyn AwsCtx>, user: &User, id: &Id) -> Result<AwsAccount> {
    crate::access::check(&ctx.pool(), user, id, "sqs_send", None).await?;
    let row = AwsService::from_ctx(ctx).get_row(id).await?;
    Ok(AwsAccount::from_row(&row))
}

/// The accounts `user` sees.
pub async fn accounts(ctx: &Arc<dyn AwsCtx>, user: &User) -> Result<Vec<AwsAccount>> {
    crate::http::accounts_for(ctx, user).await
}

/// Whether the account's credentials still work. Who may not configure the
/// account learns only that.
pub async fn test(ctx: &Arc<dyn AwsCtx>, user: &User, id: &Id) -> Result<AwsTestResp> {
    crate::access::check(&ctx.pool(), user, id, "discover", None).await?;
    let mut result = AwsService::from_ctx(ctx).test(id).await?;
    if !crate::access::can_configure(&ctx.pool(), user, id).await? {
        result.identity = None;
        result.message = if result.ok {
            "Connection succeeded"
        } else {
            "Connection failed"
        }
        .into();
    }
    Ok(result)
}

/// Whether a failed send is known to have queued nothing: Otto or the CLI
/// refused it, or AWS answered with an error. No answer in time is not that.
pub fn certainly_not_queued(error: &Error) -> bool {
    match error {
        Error::Upstream(text) => text.contains("waiting for a free CLI slot"),
        Error::Internal(_) => false,
        Error::Invalid(text) => {
            let lower = text.to_ascii_lowercase();
            ![
                "read timeout",
                "connection was closed",
                "connection broken",
                "timed out",
            ]
            .iter()
            .any(|lost| lower.contains(lost))
        }
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lost_answer_is_not_a_refusal() {
        for text in [
            "An error occurred (InvalidParameterValue) when calling the SendMessage operation",
            "Could not connect to the endpoint URL: \"https://sqs.eu-west-1.amazonaws.com/\"",
            "login required: the sign-in has expired",
        ] {
            assert!(certainly_not_queued(&Error::Invalid(text.into())), "{text}");
        }
        for error in [
            Error::Invalid("Read timeout on endpoint URL: \"https://sqs…\"".into()),
            Error::Invalid("Connection was closed before we received a valid response".into()),
            Error::Upstream("aws timed out after 60s".into()),
        ] {
            assert!(!certainly_not_queued(&error), "{error}");
        }
        assert!(certainly_not_queued(&Error::Forbidden(
            "AccessDenied".into()
        )));
    }
}
