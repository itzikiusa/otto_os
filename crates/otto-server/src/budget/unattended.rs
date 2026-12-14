//! Connect server-side provider discovery to the local usage policy.
use crate::{routes::usage::active_limit_providers_cached, state::ServerCtx};
use otto_core::{
    api::{UnattendedStatus, UnattendedUpdate},
    Id, Result,
};
use otto_usage::{limits::ActiveLimitProviders, unattended::Guard};
use std::{future::Future, sync::Arc};

fn guard(ctx: &ServerCtx) -> Guard<'_, impl Future<Output = Arc<ActiveLimitProviders>> + '_> {
    Guard {
        pool: &ctx.pool,
        data_dir: &ctx.data_dir,
        providers: async { active_limit_providers_cached(&ctx.manager).await.0 },
    }
}

pub(crate) async fn admit(ctx: &ServerCtx) -> Result<()> {
    guard(ctx).admit().await
}

pub(crate) async fn status(
    ctx: &ServerCtx,
    user: &Id,
    update: Option<UnattendedUpdate>,
) -> Result<UnattendedStatus> {
    guard(ctx).status(user, update).await
}

#[cfg(test)]
mod tests;
