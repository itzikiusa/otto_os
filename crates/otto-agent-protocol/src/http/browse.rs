//! An opt-in search over persisted thread summaries. The ordinary inbox
//! response stays an array so old apps can still use the same endpoint.
use super::*;
use otto_core::agent_runtime::{RuntimeSessionStatus, TurnOutcome};

#[derive(Deserialize, Default)]
#[serde(default)]
pub(super) struct QueryParams {
    browse: bool,
    q: String,
    before_at: Option<String>,
    before_id: Option<Id>,
    /// Optional comma-separated workspace IDs to filter by (strictly intersected
    /// with the caller's authorized workspaces, OT-03.23).
    workspace_ids: Option<String>,
    /// Optional status filter (`all` | `closed` | `failed` | `completed`).
    status: Option<String>,
    /// Optional provider slug filter.
    provider: Option<String>,
}

#[derive(serde::Serialize)]
struct BrowseRow {
    #[serde(flatten)]
    base: otto_state::agent_runtime::paging::ThreadMatch,
    workspace_id: Id,
    status: RuntimeSessionStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_turn_status: Option<TurnOutcome>,
}

#[derive(serde::Serialize)]
struct Page {
    rows: Vec<BrowseRow>,
    more: bool,
}

fn parse_workspace_filter(raw: Option<&str>) -> Vec<Id> {
    let Some(s) = raw else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for part in s.split(',') {
        let trimmed = part.trim();
        if !trimmed.is_empty() && !out.iter().any(|existing: &Id| existing == trimmed) {
            out.push(trimmed.to_string());
        }
    }
    out
}

fn matches_status_filter(
    filter: Option<&str>,
    status: RuntimeSessionStatus,
    last_turn_status: Option<TurnOutcome>,
) -> bool {
    match filter.map(str::trim).unwrap_or("all") {
        "" | "all" => true,
        "closed" => status == RuntimeSessionStatus::Closed,
        "failed" => last_turn_status == Some(TurnOutcome::Failed),
        "completed" => last_turn_status == Some(TurnOutcome::Completed),
        _ => true,
    }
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
        (Some(at), Some(id)) if !at.is_empty() && !id.is_empty() => {
            Some((at.to_string(), id.to_string()))
        }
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
    let requested_ws = parse_workspace_filter(query.workspace_ids.as_deref());
    let provider_filter = query
        .provider
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);
    let status_filter = query
        .status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "all");

    let runtime = ctx.agent_runtime();
    let allowed: Option<Vec<Id>> = if user.is_root {
        None
    } else {
        let ids = runtime
            .viewable_workspace_ids(&user.id)
            .await
            .ok_or_else(|| Error::Internal("Could not load workspace membership".into()))?;
        if requested_ws.is_empty() {
            Some(ids.into_iter().collect::<Vec<_>>())
        } else {
            // Intersect requested workspaces with authoritative membership so
            // revoked or unauthorized workspaces are never queried (OT-03.23).
            let intersected: Vec<Id> = requested_ws
                .iter()
                .filter(|ws| ids.contains(ws.as_str()))
                .cloned()
                .collect();
            if intersected.is_empty() {
                return Ok(Json(Page {
                    rows: Vec::new(),
                    more: false,
                })
                .into_response());
            }
            Some(intersected)
        }
    };

    let mut matched: Vec<BrowseRow> = Vec::new();
    let mut cursor = before;
    let mut more = false;
    // Fetch pages until we collect 51 matching rows or exhaust persisted history
    // (bounded at 8 SQL pages per request to prevent unbounded scans).
    for _ in 0..8 {
        let scope = allowed.as_deref().map(|ids| (&user.id, ids));
        let before_ref = cursor.as_ref().map(|(at, id)| (at.as_str(), id.as_str()));
        let batch = runtime
            .repo()
            .browse_threads(scope, query.q.trim(), before_ref)
            .await?;
        let batch_has_more = batch.len() > 50;
        let scan_len = batch.len().min(50);
        for item in batch.into_iter().take(scan_len) {
            cursor = Some((item.last_active_at.clone(), item.id.clone()));
            let Ok(rec) = runtime.repo().get(&item.id).await else {
                continue;
            };
            let s = rec.session;
            if user.is_root && !requested_ws.is_empty() && !requested_ws.contains(&s.workspace_id) {
                continue;
            }
            if let Some(ref p) = provider_filter {
                if item.provider.to_ascii_lowercase() != *p {
                    continue;
                }
            }
            if !matches_status_filter(status_filter, s.status, s.last_turn_status) {
                continue;
            }
            matched.push(BrowseRow {
                base: item,
                workspace_id: s.workspace_id,
                status: s.status,
                last_turn_status: s.last_turn_status,
            });
            if matched.len() > 50 {
                more = true;
                break;
            }
        }
        if matched.len() > 50 || !batch_has_more {
            if batch_has_more && matched.len() >= 50 {
                more = true;
            }
            break;
        }
    }
    matched.truncate(50);
    Ok(Json(Page {
        rows: matched,
        more,
    })
    .into_response())
}
