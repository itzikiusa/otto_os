//! Read-only owner report. Reuse the live, all-target approval gate, including
//! workspace ceilings and explicit denials. Never load scripts or credentials.
use super::*;
use otto_core::access::RuleEffect;
use otto_state::DbPool;
use serde_json::{json, Value};

pub async fn pending(pool: &DbPool, cursor: Option<&str>) -> Result<(Vec<Value>, Option<String>)> {
    // Keyset paging keeps later reviews reachable even when an earlier
    // approval disappears between pages. Never load the change script.
    let (after, key): (String, String) = cursor
        .map(serde_json::from_str)
        .transpose()
        .map_err(|_| Error::Invalid("invalid approval cursor".into()))?
        .unwrap_or_default();
    type Row = (String, String, String, Option<String>, String, String);
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT id,author_id,real_author_id,executor_id,targets_json,created_at FROM database_changes
         WHERE status='awaiting_review' AND (created_at,id) > (?,?) ORDER BY created_at,id LIMIT 101",
    )
    .bind(after)
    .bind(key)
    .fetch_all(pool)
    .await
    .map_err(|e| Error::Internal(format!("pending reviews: {e}")))?;
    let next = (rows.len() > 100).then(|| json!([rows[99].5, rows[99].0]).to_string());
    let users = UsersRepo::new(pool.clone()).list().await?;
    let repo = ResourceAccessRepo::new(pool.clone());
    let connections = ConnectionsRepo::new(pool.clone());
    let checker = ResourceAccess::new(pool.clone());
    let mut pending = vec![];
    for (id, author, real, executor, raw, _) in rows.into_iter().take(100) {
        let targets: Vec<ChangeTarget> = serde_json::from_str(&raw)
            .map_err(|e| Error::Internal(format!("pending review targets: {e}")))?;
        let mut eligible = false;
        for user in users
            .iter()
            .filter(|u| !u.disabled && u.id != author && u.id != real)
        {
            match authorize_targets(pool, user, &targets, "change_approve").await {
                Ok(_) => {
                    eligible = true;
                    break;
                }
                Err(Error::Forbidden(_) | Error::NotFound(_) | Error::Invalid(_)) => (),
                Err(e) => return Err(e),
            }
        }
        let mut resources = vec![];
        for target in &targets {
            let conn = match connections.get(&target.connection_id).await {
                Ok(c) => c,
                Err(Error::NotFound(_)) => {
                    resources.push(json!({"name":"Removed connection","owner":null,"environment":"unknown","freeze":false,"read_only":true}));
                    continue;
                }
                Err(e) => return Err(e),
            };
            let owner = users
                .iter()
                .find(|u| u.id == conn.created_by)
                .map(|u| &u.username);
            let mut freeze = false;
            if let Some(user) = users.iter().find(|u| Some(&u.id) == executor.as_ref()) {
                let policy = repo.get_policy(ResourceKind::Connection, &conn.id).await?;
                let resource = ResourceRef {
                    kind: policy.kind,
                    id: conn.id.clone(),
                    child: Some(child(target).into()),
                };
                let decision = checker
                    .preview(user, &policy, &resource, "change_execute")
                    .await?;
                freeze = policy.rules.iter().any(|r| {
                    r.effect == RuleEffect::Deny
                        && r.metadata.as_ref().is_some_and(|m| m.change_freeze)
                        && decision.matched_rule_ids.contains(&r.id)
                });
            }
            resources.push(
                json!({"name":conn.name,"environment":conn.environment.as_str(),
                "owner":owner,"freeze":freeze,"read_only":conn.read_only}),
            );
        }
        pending.push(json!({"id":id,"eligible":eligible,"resources":resources}));
    }
    Ok((pending, next))
}
