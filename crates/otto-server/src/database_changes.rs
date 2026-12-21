//! Reviewed database changes: authorization and preflight around the durable
//! state machine. Only the persisted claimed artifact reaches the DB adapter.
use crate::state::ServerCtx;
use otto_core::access::ResourceKind;
use otto_core::auth::AuthContext;
use otto_core::domain::User;
use otto_core::{Error, Result};
pub(crate) use otto_dbviewer::review::{
    annotations, author, authorize_targets, drift, normalize, overlaps, rehearsal, token_gate,
};
use otto_state::database_changes::{
    ChangeTarget, DatabaseChange, DatabaseChangesRepo, TargetSnapshot,
};
use otto_state::{ConnectionsRepo, ResourceAccessRepo, UsersRepo};

/// Live feature, membership and deny-wins checks for every target.
pub async fn authorize(
    ctx: &ServerCtx,
    user: &User,
    targets: &[ChangeTarget],
    op: &str,
) -> Result<()> {
    authorize_targets(&ctx.pool, user, targets, op).await
}
pub async fn visible(ctx: &ServerCtx, user: &User, change: &DatabaseChange) -> bool {
    overlaps::visible(&ctx.pool, user, change).await
}
pub async fn notify_unlocked(ctx: &ServerCtx, change: &DatabaseChange) {
    if let Ok(notices) = overlaps::unlocked(&ctx.pool, change).await {
        let service = ctx.notifications();
        for notice in notices {
            if service.create(notice).await.is_err() {
                tracing::warn!(change_id=%change.id,"could not persist target availability notice");
            }
        }
    }
}
pub async fn load_visible(ctx: &ServerCtx, auth: &AuthContext, id: &str) -> Result<DatabaseChange> {
    token_gate(auth)?;
    let change = DatabaseChangesRepo::new(ctx.pool.clone()).get(id).await?;
    if !visible(ctx, &auth.effective_user, &change).await {
        return Err(Error::NotFound("database change".into()));
    }
    Ok(change)
}
pub async fn snapshots(
    ctx: &ServerCtx,
    change: &DatabaseChange,
    executor: &User,
) -> Result<Vec<TargetSnapshot>> {
    authorize(ctx, executor, &change.targets, "change_execute").await?;
    let mut out = Vec::new();
    for target in &change.targets {
        let conn = ConnectionsRepo::new(ctx.pool.clone())
            .get(&target.connection_id)
            .await?;
        if conn.read_only {
            return Err(Error::Forbidden(
                "a read-only connection cannot execute a reviewed change".into(),
            ));
        }
        // Preflight checks the native credential ceiling without running SQL.
        ctx.db_explorer
            .preflight_approved_change(&conn.id, &executor.id, Some(&target.node), &change.script)
            .await?;
        out.push(TargetSnapshot {
            target: target.clone(),
            environment: conn.environment.as_str().into(),
            policy_revision: ResourceAccessRepo::new(ctx.pool.clone())
                .get_policy(ResourceKind::Connection, &conn.id)
                .await?
                .revision,
            connection_fingerprint: ctx
                .db_explorer
                .change_target_fingerprint(&conn.id, &executor.id, Some(&target.node))
                .await?,
        });
    }
    Ok(out)
}
pub async fn fresh_approval(
    ctx: &ServerCtx,
    change: &DatabaseChange,
) -> Result<Vec<TargetSnapshot>> {
    let users = UsersRepo::new(ctx.pool.clone());
    let author = users.get(&change.author_id).await?;
    authorize(ctx, &author, &change.targets, "change_submit").await?;
    let executor = users
        .get(
            change
                .executor_id
                .as_ref()
                .ok_or_else(|| Error::Conflict("validate and select an executor first".into()))?,
        )
        .await?;
    let snapshots = snapshots(ctx, change, &executor).await?;
    if otto_state::database_changes::artifact_hash(change, &executor.id, &snapshots)?
        != change.content_hash
    {
        return Err(Error::Conflict("approval is stale: revise and validate the change against current permissions and credentials".into()));
    }
    if change.status != "running" {
        drift::check(&ctx.db_explorer, &ctx.pool, change, None).await?;
    }
    Ok(snapshots)
}
/// Batch adapters return Ok even when a later statement failed. Interpret every
/// nested result before deciding that an execution completed successfully.
fn result_progress(result: &otto_dbviewer::types::QueryResult) -> (bool, usize) {
    let mut success = !result.errored;
    let mut completed = usize::from(!result.errored);
    for next in &result.more_results {
        let (ok, n) = result_progress(next);
        success &= ok;
        completed += n;
    }
    (success, completed)
}
/// The executor's credential while a target runs. A token that no longer authenticates
/// (expired, signed out) lets the running target finish; the loop re-authenticates
/// before the next one. A restricted credential or another identity stops it now.
fn executor_token_holds(live: Result<AuthContext>, auth: &AuthContext) -> Result<()> {
    let live = match live {
        Err(Error::Unauthorized) => return Ok(()),
        live => live?,
    };
    token_gate(&live)?;
    if live.effective_user.id != auth.effective_user.id || live.real_user.id != auth.real_user.id {
        return Err(Error::Forbidden("executor identity changed".into()));
    }
    Ok(())
}
/// Detached after durable claim so closing a browser does not abandon the ledger.
/// Each target is reauthorized, and an unknown target stops the remaining rollout.
pub async fn run_claimed(ctx: ServerCtx, change: DatabaseChange, auth: AuthContext, token: String) {
    let repo = DatabaseChangesRepo::new(ctx.pool.clone());
    let result: Result<()> =
        async {
            for attempt in repo.attempts(&change.id).await? {
                if attempt.state != "queued" {
                    continue;
                }
                let live = ctx.authenticator.authenticate(&token).await?;
                token_gate(&live)?;
                if live.effective_user.id != auth.effective_user.id
                    || live.real_user.id != auth.real_user.id
                {
                    return Err(Error::Forbidden("executor identity changed".into()));
                }
                let current = repo.get(&change.id).await?;
                if current.status != "running" {
                    break;
                }
                fresh_approval(&ctx, &current).await?;
                let approver =
                    UsersRepo::new(ctx.pool.clone())
                        .get(current.approved_by.as_ref().ok_or_else(|| {
                            Error::Forbidden("independent approval missing".into())
                        })?)
                        .await?;
                authorize(&ctx, &approver, &current.targets, "change_approve").await?;
                drift::check(&ctx.db_explorer, &ctx.pool, &current, Some(attempt.ordinal as usize)).await?;
                repo.start_attempt(&attempt.id).await?;
                let execution=ctx.db_explorer.execute_approved_change(&change.id,&attempt.id,&auth.effective_user.id);
                tokio::pin!(execution);
                let mut interval=tokio::time::interval(std::time::Duration::from_millis(500));
                interval.reset();
                let (mut seen_rev,mut seen_group)=(otto_rbac::tokens::revocation_generation(),otto_state::resource_access::group_membership_generation());
                let mut seen_policy_rev:Option<i64>=sqlx::query_scalar("SELECT revision FROM resource_access_policies WHERE resource_kind='connection' AND resource_id=?").bind(&attempt.connection_id).fetch_optional(&ctx.pool).await.ok().flatten();
                let mut last_policy_check=std::time::Instant::now();
                let (success,completed)=loop {
                    tokio::select! {
                        result=&mut execution=>break match result {Ok(result)=>{let (ok,n)=result_progress(&result);(ok,Some(n))},Err(_)=>(false,None)},
                        _=interval.tick()=>{
                            let (rev_gen,group_gen)=(otto_rbac::tokens::revocation_generation(),otto_state::resource_access::group_membership_generation());
                            let mut changed=rev_gen!=seen_rev||group_gen!=seen_group;
                            if !changed && last_policy_check.elapsed()>=std::time::Duration::from_secs(5) {
                                last_policy_check=std::time::Instant::now();
                                let cur_rev:Option<i64>=sqlx::query_scalar("SELECT revision FROM resource_access_policies WHERE resource_kind='connection' AND resource_id=?").bind(&attempt.connection_id).fetch_optional(&ctx.pool).await.ok().flatten();
                                changed=cur_rev!=seen_policy_rev;
                                seen_policy_rev=cur_rev;
                            }
                            if !changed { continue; }
                            (seen_rev,seen_group)=(rev_gen,group_gen);
                            let eligible:Result<()>=async {
                                executor_token_holds(ctx.authenticator.authenticate(&token).await,&auth)?;
                                let author=UsersRepo::new(ctx.pool.clone()).get(&current.author_id).await?;
                                authorize(&ctx,&author,&current.targets,"change_submit").await?;
                                authorize(&ctx,&approver,&current.targets,"change_approve").await?;
                                Ok(())
                            }.await;
                            if eligible.is_err() {
                                let _=repo.request_cancel(&current,&auth.effective_user.id,&auth.real_user.id).await;
                                let _=tokio::time::timeout(std::time::Duration::from_secs(5),&mut execution).await;
                                break (false,None);
                            }
                        }
                    }
                };
                // A concurrent cancellation already records unknown; never overwrite
                // that outcome with a late success response (the guarded write
                // answers Conflict). Any other error (SQLITE_BUSY past the busy
                // timeout, a full disk) is retried; if it still fails, stop
                // before the next target — `finish` then records the attempt,
                // still `running`, as outcome_unknown rather than failed.
                let mut recorded = false;
                for delay_ms in [0u64, 250, 1_000] {
                    if delay_ms > 0 {
                        tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
                    }
                    match repo.finish_attempt_progress(&attempt.id, success, completed).await {
                        Ok(()) => {
                            recorded = true;
                            break;
                        }
                        Err(Error::Conflict(_)) => break,
                        Err(error) => {
                            tracing::warn!(change_id=%change.id,attempt_id=%attempt.id,error=%error,"could not record attempt outcome; retrying")
                        }
                    }
                }
                if !success || !recorded {
                    break;
                }
            }
            Ok(())
        }
        .await;
    if result.is_err() {
        tracing::warn!(change_id=%change.id,"reviewed change stopped before the next target; no automatic retry");
    }
    if let Err(error) = repo
        .finish(&change.id, &auth.effective_user.id, &auth.real_user.id)
        .await
    {
        tracing::error!(change_id=%change.id,error=%error,"could not finalize reviewed change ledger");
    } else {
        notify_unlocked(&ctx, &change).await;
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    /// A lapsed executor token lets the running target finish; a changed
    /// identity or a restricted credential still stops it (C-013).
    #[tokio::test]
    async fn a_lapsed_executor_token_finishes_the_running_target() {
        let dir = tempfile::tempdir().unwrap();
        let pool = otto_state::open(&dir.path().join("t.db")).await.unwrap();
        let users = UsersRepo::new(pool.clone());
        let me = users.create("me", "h", "Me", false).await.unwrap();
        let other = users.create("other", "h", "Other", false).await.unwrap();
        let auth = AuthContext::automation(&me, "test");
        assert!(executor_token_holds(Err(Error::Unauthorized), &auth).is_ok());
        assert!(executor_token_holds(Ok(auth.clone()), &auth).is_ok());
        let swapped = AuthContext::automation(&other, "test");
        assert!(executor_token_holds(Ok(swapped), &auth).is_err());
        let mut restricted = auth.clone();
        restricted.mcp_only = true;
        assert!(executor_token_holds(Ok(restricted), &auth).is_err());
        assert!(executor_token_holds(Err(Error::Internal("db".into())), &auth).is_err());
    }
    #[test]
    fn a_failed_later_statement_never_marks_the_batch_successful() {
        let mut result = otto_dbviewer::types::QueryResult::empty();
        let mut failed = otto_dbviewer::types::QueryResult::empty();
        failed.errored = true;
        result.more_results.push(failed);
        assert_eq!(result_progress(&result), (false, 1));
        let mut nested = otto_dbviewer::types::QueryResult::empty();
        nested.more_results.push(result);
        assert_eq!(result_progress(&nested), (false, 2));
        assert_eq!(
            result_progress(&otto_dbviewer::types::QueryResult::empty()),
            (true, 1)
        );
    }
}
