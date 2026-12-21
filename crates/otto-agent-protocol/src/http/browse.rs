//! An opt-in search over persisted thread summaries. The ordinary inbox
//! response stays an array so old apps can still use the same endpoint.
use super::*;

#[derive(Deserialize, Default)]
#[serde(default)]
pub(super) struct QueryParams {
    browse: bool,
    q: String,
    before_at: Option<String>,
    before_id: Option<Id>,
}

#[derive(serde::Serialize)]
struct Page {
    rows: Vec<otto_state::agent_runtime::paging::ThreadMatch>,
    more: bool,
}

pub(super) async fn index(
    State(ctx): State<Arc<dyn RuntimeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Query(query): Query<QueryParams>,
) -> ApiResult<Response> {
    if !query.browse {
        return Ok(list_all(State(ctx), Extension(AuthUser(user)))
            .await?
            .into_response());
    }
    let before = match (query.before_at.as_deref(), query.before_id.as_deref()) {
        (None, None) => None,
        (Some(at), Some(id)) if !at.is_empty() && !id.is_empty() => Some((at, id)),
        _ => {
            return Err(ApiErr(Error::Invalid(
                "Both cursor fields are required".into(),
            )))
        }
    };
    if query.q.chars().nth(256).is_some() {
        return Err(ApiErr(Error::Invalid(
            "Search must be 256 characters or fewer".into(),
        )));
    }
    let runtime = ctx.agent_runtime();
    let allowed = if user.is_root {
        None
    } else {
        let ids = runtime
            .viewable_workspace_ids(&user.id)
            .await
            .ok_or_else(|| Error::Internal("Could not load workspace membership".into()))?;
        Some(ids.into_iter().collect::<Vec<_>>())
    };
    let scope = allowed.as_deref().map(|ids| (&user.id, ids));
    let mut rows = runtime
        .repo()
        .browse_threads(scope, query.q.trim(), before)
        .await?;
    let more = rows.len() > 50;
    rows.truncate(50);
    Ok(Json(Page { rows, more }).into_response())
}
