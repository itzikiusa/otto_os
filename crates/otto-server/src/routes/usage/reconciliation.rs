//! On-demand diagnostics for root. Read the final structured turn, not a
//! session-wide sum: earlier measurements can coexist with a missing final.
//! PTYs have no reliable turn boundary, so only flag a complete absence.
use super::{ApiError, ApiResult, ServerCtx};
use serde_json::{json, Value};
use sqlx::Row;

const LIMIT: usize = 2000;
const CLOSED: &str = r#"
WITH ended AS (
    SELECT id, workspace_id, provider, created_at, last_active_at, 'terminal' AS surface,
           NULLIF(provider_session_id, '') AS alias,
           CASE WHEN json_valid(meta_json) THEN json_extract(meta_json,'$.account_id') END AS login
    FROM sessions
    WHERE status='exited' AND kind='agent' AND provider!='shell' AND date(last_active_at, 'localtime') >= ?1
    UNION ALL
    SELECT id, workspace_id, provider, created_at, last_active_at, 'thread',
           NULLIF(native_thread_id, ''),
           CASE WHEN json_valid(meta) THEN json_extract(meta,'$.account_id') END
    FROM agent_runtime_sessions WHERE closed=1 AND date(last_active_at, 'localtime') >= ?1
), recent AS (
    SELECT * FROM ended ORDER BY last_active_at DESC, id LIMIT ?2
)
SELECT recent.*, CASE WHEN surface='thread' THEN (
    SELECT CASE WHEN json_valid(payload_json) THEN json_object(
        'id',entity_id, 'usage',json_extract(payload_json,'$.turn_token_usage'),
        'started_at',json_extract(payload_json,'$.started_at'),
        'completed_at',json_extract(payload_json,'$.completed_at')) END
    FROM agent_runtime_entities
    WHERE session_id=recent.id AND kind='turn' ORDER BY sequence DESC LIMIT 1
) END AS final_turn
FROM recent ORDER BY last_active_at DESC, id"#;

fn db_error(e: sqlx::Error) -> ApiError {
    tracing::warn!(%e, "usage reconciliation unavailable");
    ApiError(otto_core::Error::Internal(
        "Could not check closed sessions".into(),
    ))
}

fn final_state(turn: Option<&Value>, measured: bool, tailed: bool) -> &'static str {
    if let Some(turn) = turn {
        let u = &turn["usage"];
        if u["unreported"].is_null() {
            if let (Some(i), Some(o)) = (u["input_tokens"].as_u64(), u["output_tokens"].as_u64()) {
                return if i == 0
                    && o == 0
                    && u["reasoning_tokens"].as_u64().unwrap_or_default() == 0
                {
                    "zero"
                } else if !measured {
                    "pending"
                } else {
                    "measured"
                };
            }
        }
        if !tailed {
            return "missing_final";
        }
    }
    if measured {
        "measured"
    } else {
        "no_counts"
    }
}

pub(super) async fn coverage(ctx: &ServerCtx, days: u32, otto_only: bool) -> ApiResult<Value> {
    let start = chrono::Local::now().date_naive() - chrono::Days::new(u64::from(days - 1));
    let rows = sqlx::query(CLOSED)
        .bind(start.to_string())
        .bind((LIMIT + 1) as i64)
        .fetch_all(&ctx.pool)
        .await
        .map_err(db_error)?;
    let closed = &rows[..rows.len().min(LIMIT)];
    let ids = closed_ids(closed).map_err(db_error)?;
    let totals = ctx
        .usage
        .closed_session_tokens(days, otto_only, &ids)
        .await
        .map_err(ApiError)?;
    let observations = reconcile(closed, totals).map_err(db_error)?;
    let imports = ctx
        .usage
        .import_gaps(start, otto_only)
        .await
        .map_err(ApiError)?;
    Ok(json!({"observations":observations,"truncated": rows.len() > LIMIT,"imports":imports}))
}

type Totals = std::collections::HashMap<(String, String, String, String), u64>;

fn closed_ids(rows: &[sqlx::sqlite::SqliteRow]) -> sqlx::Result<Vec<String>> {
    let mut ids = std::collections::HashSet::with_capacity(rows.len());
    for row in rows {
        ids.insert(row.try_get::<String, _>("id")?);
        if let Some(alias) = row.try_get::<Option<String>, _>("alias")? {
            ids.insert(alias);
        }
    }
    Ok(ids.into_iter().collect())
}

/// A late relink preserves the raw provider session ID in the durable sort
/// key. Prefer direct IDs. When profiles reuse an alias, require a unique
/// matching owner in this workspace and provider before assigning the row.
fn reconcile(rows: &[sqlx::sqlite::SqliteRow], totals: Totals) -> sqlx::Result<Vec<Value>> {
    use std::collections::{BTreeMap, HashMap};
    let mut direct = HashMap::new();
    let mut aliases = HashMap::new();
    let mut logins = Vec::with_capacity(rows.len());
    let mut measured = vec![BTreeMap::<String, u64>::new(); rows.len()];
    for (i, row) in rows.iter().enumerate() {
        let workspace = row.try_get::<&str, _>("workspace_id")?;
        let provider = row.try_get::<&str, _>("provider")?;
        let sid = row.try_get::<&str, _>("id")?;
        let login = row
            .try_get::<Option<&str>, _>("login")?
            .filter(|s| !s.is_empty());
        logins.push(login);
        direct.insert((sid, workspace, provider), i);
        if let Some(alias) = row.try_get::<Option<&str>, _>("alias")? {
            aliases
                .entry((alias, workspace, provider))
                .or_insert_with(Vec::new)
                .push(i);
        }
    }
    for ((sid, workspace, provider, account), tokens) in totals {
        let key = (sid.as_str(), workspace.as_str(), provider.as_str());
        let owner = direct.get(&key).copied().or_else(|| {
            let candidates = aliases.get(&key)?;
            let mut exact = candidates
                .iter()
                .copied()
                .filter(|&i| logins[i] == Some(account.as_str()));
            if let Some(first) = exact.next() {
                return exact.next().is_none().then_some(first);
            }
            let mut unknown = candidates.iter().copied().filter(|&i| logins[i].is_none());
            let first = unknown.next()?;
            unknown.next().is_none().then_some(first)
        });
        if let Some(i) = owner {
            if logins[i].is_none_or(|v| v == account) {
                let total = measured[i].entry(account).or_default();
                *total = total.saturating_add(tokens);
            }
        }
    }
    let mut observations = Vec::with_capacity(rows.len());
    for ((r, login), accounts) in rows.iter().zip(logins).zip(measured) {
        let sid = r.try_get::<&str, _>("id")?;
        let provider = r.try_get::<&str, _>("provider")?;
        let turn = r
            .try_get::<Option<&str>, _>("final_turn")?
            .and_then(|raw| serde_json::from_str::<Value>(raw).ok());
        let state = final_state(
            turn.as_ref(),
            !accounts.is_empty(),
            otto_usage::transcript_tailed(provider),
        );
        let created = r.try_get::<&str, _>("created_at")?;
        let ended = r.try_get::<&str, _>("last_active_at")?;
        let login = login.or_else(|| {
            if accounts.len() == 1 {
                accounts
                    .keys()
                    .next()
                    .map(String::as_str)
                    .filter(|s| !s.is_empty())
            } else {
                None
            }
        });
        let known = accounts.values().copied().reduce(u64::saturating_add);
        let mut observation = json!({
            "session_id":sid, "provider":provider, "account_id":login,
            "started":turn.as_ref().and_then(|t| t["started_at"].as_str()).unwrap_or(created),
            "ended":turn.as_ref().and_then(|t| t["completed_at"].as_str()).unwrap_or(ended),
            "surface":r.try_get::<&str,_>("surface")?, "state":state,
            "known_tokens":known, "turn_id":turn.as_ref().and_then(|v| v["id"].as_str())
        });
        if accounts.len() > 1 {
            observation["account_totals"] = json!(accounts);
        }
        observations.push(observation);
    }
    Ok(observations)
}

/// A retry link is explanatory only. Never join it to the cost sum or treat
/// parallel children of a step as repeated attempts. The persisted node must
/// explicitly identify this session as its last attempt.
pub(super) async fn links(ctx: &ServerCtx, events: &mut [Value]) -> ApiResult<()> {
    let ids: Vec<_> = events
        .iter()
        .filter(|v| v["workspace_id"] != otto_usage::EXTERNAL_WORKSPACE)
        .filter_map(|v| v["session_id"].as_str())
        .collect();
    if ids.is_empty() {
        return Ok(());
    }
    let rows = sqlx::query(r#"
        WITH ids AS (SELECT value FROM json_each(?1)), owners AS (
            SELECT id, workspace_id, meta AS m FROM agent_runtime_sessions WHERE id IN ids AND json_valid(meta)
            UNION ALL
            SELECT id, workspace_id, meta_json AS m FROM sessions WHERE id IN ids AND json_valid(meta_json)
        )
        SELECT o.id, o.workspace_id, r.id AS run_id,
               json_extract(n.value,'$.node_id') AS node,
               json_extract(n.value,'$.attempts') AS attempt
        FROM owners o JOIN workflow_runs r ON r.id=json_extract(o.m,'$.run_id')
             AND r.workspace_id=o.workspace_id
        JOIN json_each(r.nodes_json) n ON json_extract(n.value,'$.node_id')=json_extract(o.m,'$.node_id')
        WHERE json_extract(n.value,'$.attempts') > 1 AND (
            json_extract(n.value,'$.thread.thread_id')=o.id OR
            (json_extract(n.value,'$.sessions[#-1]')=o.id
             AND json_array_length(n.value,'$.sessions')=json_extract(n.value,'$.attempts')))
    "#).bind(json!(ids).to_string()).fetch_all(&ctx.pool).await.map_err(db_error)?;
    for row in rows {
        let sid: String = row.try_get("id").map_err(db_error)?;
        let ws: String = row.try_get("workspace_id").map_err(db_error)?;
        let link = json!({
            "run_id": row.try_get::<String,_>("run_id").map_err(db_error)?,
            "node": row.try_get::<String,_>("node").map_err(db_error)?,
            "attempt": row.try_get::<i64,_>("attempt").map_err(db_error)?,
        });
        for event in events
            .iter_mut()
            .filter(|e| e["session_id"] == sid && e["workspace_id"] == ws)
        {
            event["retry"] = link.clone();
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn final_evidence_outweighs_prior_spend_and_preserves_zero() {
        assert_eq!(
            final_state(Some(&json!({"usage": null})), true, false),
            "missing_final"
        );
        assert_eq!(
            final_state(
                Some(&json!({"usage":{"input_tokens":0,"output_tokens":0}})),
                false,
                false
            ),
            "zero"
        );
        assert_eq!(
            final_state(
                Some(&json!({"usage":{"input_tokens":0,"output_tokens":0,"unreported":"both"}})),
                false,
                false
            ),
            "missing_final"
        );
        assert_eq!(final_state(None, false, true), "no_counts");
        assert_eq!(final_state(None, true, true), "measured");
    }

    #[tokio::test]
    async fn scan_status_is_root_only_and_both_detail_routes_enforce_root() {
        use axum::{
            body::{to_bytes, Body},
            http::{Request, StatusCode},
            routing::get,
            Router,
        };
        use otto_core::auth::{with_request_credential, AuthUser, RequestCredential};
        use tower::ServiceExt;
        let pool = crate::test_support::mem_pool().await;
        let tmp = tempfile::tempdir().unwrap();
        let ctx = ServerCtx::for_tests(&pool, tmp.path()).await;
        ctx.usage.set_tailer_status(otto_usage::TailerStatus {
            state: otto_usage::TailerState::Running,
            cause: None,
        });
        let users = otto_state::UsersRepo::new(pool.clone());
        let root = users.create("root", "x", "Root", true).await.unwrap();
        let member = users.create("member", "x", "Member", false).await.unwrap();
        let app = Router::new()
            .route("/usage/status", get(super::super::status))
            .route("/usage/attribution", get(super::super::attribution))
            .with_state(ctx);
        let request = |path: &str, user: &otto_core::domain::User| {
            let mut req = Request::builder().uri(path).body(Body::empty()).unwrap();
            req.extensions_mut().insert(AuthUser(user.clone()));
            app.clone().oneshot(req)
        };
        for (user, withheld, has_scan) in [
            (&root, false, true),
            (&member, false, false),
            (&root, true, false),
        ] {
            let res = with_request_credential(
                RequestCredential {
                    agent: withheld,
                    root_withheld: withheld,
                },
                request("/usage/status", user),
            )
            .await
            .unwrap();
            assert_eq!(res.status(), StatusCode::OK);
            let data: Value =
                serde_json::from_slice(&to_bytes(res.into_body(), 65536).await.unwrap()).unwrap();
            assert_eq!(data.get("scan").is_some(), has_scan);
            assert_eq!(data["tailer"]["state"], "running");
            if has_scan {
                assert_eq!(data["scan"]["held"], 0);
                assert_eq!(data["scan"]["awaiting_owner"], 0);
                assert!(data["scan"]["last_full"].is_null());
            }
        }
        for detail in ["coverage", "events"] {
            let url =
                format!("/usage/attribution?detail={detail}&days=7&otto_only=true&by=pr&key=");
            assert_eq!(
                request(&url, &member).await.unwrap().status(),
                StatusCode::FORBIDDEN
            );
            let res = request(&url, &root).await.unwrap();
            assert_eq!(res.status(), StatusCode::OK);
            let data: Value =
                serde_json::from_slice(&to_bytes(res.into_body(), 65536).await.unwrap()).unwrap();
            if detail == "coverage" {
                assert_eq!(data["observations"], json!([]));
                assert_eq!(data["imports"]["ranges"], json!([]));
            } else {
                assert_eq!(data, json!({"events":[],"more":false}));
            }
        }
    }

    #[tokio::test]
    async fn late_relinks_match_terminal_and_native_aliases_without_mixing_logins() {
        let pool = crate::test_support::mem_pool().await;
        sqlx::query(
            "INSERT INTO users(id,username,password_hash,display_name,is_root,created_at)
                      VALUES('u','alice','x','Alice',0,'2026-12-01')",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO workspaces(id,name,root_path,created_at)
                      VALUES('w','W','/repo','2026-12-01')",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO sessions(id,workspace_id,kind,provider,title,status,cwd,created_by,
                       created_at,last_active_at,meta_json,provider_session_id)
                      VALUES('terminal','w','agent','codex','T','exited','/repo','u',
                         '2026-12-01','2026-12-02','{}','raw-terminal')",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO agent_runtime_sessions(id,workspace_id,provider,title,cwd,created_by,
                       created_at,last_active_at,closed,meta,native_thread_id)
                     VALUES('runtime','w','claude','R','/repo','u',
                        '2026-12-01','2026-12-03',1,?,'raw-thread')",
        )
        .bind(json!({"account_id":"A"}).to_string())
        .execute(&pool)
        .await
        .unwrap();
        let rows = sqlx::query(CLOSED)
            .bind("2026-11-20")
            .bind(2001)
            .fetch_all(&pool)
            .await
            .unwrap();
        let mut ids = closed_ids(&rows).unwrap();
        ids.sort();
        assert_eq!(ids, ["raw-terminal", "raw-thread", "runtime", "terminal"]);
        let key = |sid: &str, ws: &str, provider: &str, account: &str| {
            (
                sid.to_owned(),
                ws.to_owned(),
                provider.to_owned(),
                account.to_owned(),
            )
        };
        let mut totals = Totals::from([
            (key("raw-terminal", "w", "codex", "B"), 50),
            (key("terminal", "w", "codex", "B"), 20),
            (key("raw-terminal", "other", "codex", "B"), 999),
            (key("raw-terminal", "w", "claude", "B"), 999),
            (key("raw-thread", "w", "claude", "A"), 30),
            (key("raw-thread", "w", "claude", "B"), 999),
        ]);
        let observed = reconcile(&rows, totals.clone()).unwrap();
        assert_eq!(observed[0]["session_id"], "runtime");
        assert_eq!(observed[0]["account_id"], "A");
        assert_eq!(observed[0]["known_tokens"], 30);
        assert_eq!(observed[0]["state"], "measured");
        assert_eq!(observed[1]["session_id"], "terminal");
        assert_eq!(observed[1]["account_id"], "B");
        assert_eq!(observed[1]["known_tokens"], 70);
        assert_eq!(observed[1]["state"], "measured");
        totals.insert(key("terminal", "w", "codex", "C"), 5);
        let mixed = reconcile(&rows, totals).unwrap();
        assert_eq!(mixed[1]["known_tokens"], 75);
        assert!(mixed[1]["account_id"].is_null());
        assert_eq!(mixed[1]["account_totals"], json!({"B":70,"C":5}));
    }
}
