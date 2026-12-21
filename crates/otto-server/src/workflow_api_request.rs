//! Connect workflow variable resolution to the shared API-client engine.
use super::*;
use otto_workflows::bindings::{bind_path, Lookup};

pub(super) async fn execute(
    ctx: &ServerCtx,
    ws: &Workspace,
    user: &User,
    params: &Value,
    input: &Value,
    lookup: &Lookup<'_>,
) -> Result<(Value, Vec<String>)> {
    otto_apiclient::workflow::execute(ctx, ws, user, params, |url, map| {
        bind_path(url, map, input, lookup)
    })
    .await
}
