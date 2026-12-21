//! Root-only, read-only impact reports. Never resolve credentials or contact
//! targets. Membership previews use the same gates as the effective-access UI.
use super::*;

fn review_error(e: sqlx::Error) -> Error {
    Error::Internal(format!("access review: {e}"))
}

async fn group_policies(pool: &DbPool, group: &Id) -> Result<Vec<(Option<String>, AccessPolicy)>> {
    let rows: Vec<(Option<String>, String)> = sqlx::query_as(
        "SELECT CASE p.resource_kind
             WHEN 'connection' THEN (SELECT name FROM connections WHERE id=p.resource_id)
             WHEN 'mcp_server' THEN (SELECT name FROM mcp_servers WHERE id=p.resource_id)
             WHEN 'aws_account' THEN (SELECT name FROM aws_accounts WHERE id=p.resource_id)
             WHEN 'k8s_cluster' THEN (SELECT name FROM k8s_clusters WHERE id=p.resource_id)
         END, v.policy_json
         FROM resource_access_policies p JOIN resource_access_policy_versions v
           USING(resource_kind,resource_id,revision)
         WHERE EXISTS (SELECT 1 FROM json_each(v.policy_json,'$.rules') r
          WHERE json_extract(r.value,'$.subject_kind')='group'
            AND json_extract(r.value,'$.subject_id')=?)
         ORDER BY p.resource_kind, p.resource_id",
    )
    .bind(group)
    .fetch_all(pool)
    .await
    .map_err(review_error)?;
    rows.into_iter()
        .map(|(name, raw)| {
            let policy = serde_json::from_str(&raw)
                .map_err(|e| Error::Internal(format!("access review policy: {e}")))?;
            Ok((name, policy))
        })
        .collect()
}

pub async fn impact(pool: &DbPool, group: &Id, uid: &Id, add: bool) -> Result<Value> {
    let repo = ResourceAccessRepo::new(pool.clone());
    let team = repo.get_group(group).await?;
    let policies = group_policies(pool, group).await?;
    member_impact(pool, &team, uid, add, &policies).await
}

/// Deletion lifts every deny as well as every grant. Review each membership
/// against the same policy heads, including grants through overlapping groups.
pub async fn deletion(pool: &DbPool, group: &Id) -> Result<Value> {
    let repo = ResourceAccessRepo::new(pool.clone());
    let team = repo.get_group(group).await?;
    let members = repo.group_members(group).await?;
    let policies = group_policies(pool, group).await?;
    let mut impacts = Vec::with_capacity(members.len());
    for uid in &members {
        impacts.push(member_impact(pool, &team, uid, false, &policies).await?);
    }
    let token = hex::encode(Sha256::digest(
        serde_json::to_vec(&(&team, &policies, &impacts))
            .map_err(|e| Error::Internal(e.to_string()))?,
    ));
    Ok(json!({"token":token, "group":team.name, "members":impacts}))
}

async fn member_impact(
    pool: &DbPool,
    team: &otto_core::access::AccessGroup,
    uid: &Id,
    add: bool,
    policies: &[(Option<String>, AccessPolicy)],
) -> Result<Value> {
    let group = &team.id;
    let repo = ResourceAccessRepo::new(pool.clone());
    let user = UsersRepo::new(pool.clone()).get(uid).await?;
    let before = repo.groups_for_user(uid).await?;
    if before.contains(group) == add {
        return Err(Error::Conflict(
            "membership changed, reload the group".into(),
        ));
    }
    let mut after = before.clone();
    if add {
        after.push(group.clone());
    } else {
        after.retain(|g| g != group);
    }
    let mut impacts = vec![];
    for (name, policy) in policies {
        // Orphans remain in the historical report, but cannot grant access.
        let Some(name) = name else { continue };
        if policy.mode == AccessMode::Legacy {
            continue;
        }
        let named: BTreeSet<String> = policy
            .rules
            .iter()
            .filter_map(|r| r.children.as_ref())
            .flatten()
            .cloned()
            .collect();
        // Every name outside the union has the same result under exact scopes.
        let mut other = "_".to_string();
        while named.contains(&other) {
            other.push('_');
        }
        let mut children = vec![None];
        children.extend(named.into_iter().map(Some));
        children.push(Some(other.clone()));
        let previous = decisions_batch(pool, &user, policy, &children, &before).await?;
        let proposed = decisions_batch(pool, &user, policy, &children, &after).await?;
        let mut scopes = vec![];
        for (old, new) in previous.into_iter().zip(proposed) {
            let other_children = new.child.as_ref() == Some(&other);
            let mut gained = vec![];
            let mut lost = vec![];
            let mut denied = vec![];
            for (op, decision) in new.operations {
                let allowed = old.operations[&op].allowed;
                if !allowed && decision.allowed {
                    gained.push(op.clone());
                }
                if allowed && !decision.allowed {
                    lost.push(op.clone());
                }
                if !decision.allowed
                    && policy.rules.iter().any(|rule| {
                        rule.effect == RuleEffect::Deny
                            && decision.matched_rule_ids.contains(&rule.id)
                    })
                {
                    denied.push(op);
                }
            }
            if !gained.is_empty() || !lost.is_empty() || !denied.is_empty() {
                scopes.push(json!({"child":new.child.filter(|_| !other_children),"other_children":other_children,"gained":gained,"lost":lost,"denied":denied}));
            }
        }
        impacts.push(json!({"name":name,"kind":policy.kind,"resource_id":policy.resource_id,"revision":policy.revision,"scopes":scopes}));
    }
    let token = hex::encode(Sha256::digest(
        serde_json::to_vec(&(&team, uid, &user.username, add, &before, &impacts))
            .map_err(|e| Error::Internal(e.to_string()))?,
    ));
    Ok(json!({"token":token,"targets":impacts,"group":team.name,"username":user.username}))
}

pub async fn team(pool: &DbPool, group: &Id) -> Result<Value> {
    let repo = ResourceAccessRepo::new(pool.clone());
    let members = repo.group_members(group).await?;
    let policies = group_policies(pool, group).await?;
    let now = chrono::Utc::now();
    let mut rules = vec![];
    for (name, policy) in policies {
        let name = name.as_deref().unwrap_or("Removed resource");
        for r in policy
            .rules
            .iter()
            .filter(|r| r.subject_kind == SubjectKind::Group && r.subject_id == *group)
        {
            rules.push(json!({
                "name":name,"kind":policy.kind,"revision":policy.revision,"mode":policy.mode,
                "effect":r.effect,"operations":r.operations,"delegation":r.grantable_operations,
                "children":r.children.as_ref().map(Vec::len),"expired":!r.active_at(now)
            }));
        }
    }
    // Suggest retirement only for an unreferenced group with a peer
    // containing precisely the same members. Neither team is edited.
    let duplicate: Option<String> = if rules.is_empty() {
        sqlx::query_scalar(
            "SELECT g.name FROM access_groups g WHERE g.id<>?1
               AND NOT EXISTS (SELECT user_id FROM access_group_members WHERE group_id=?1
                               EXCEPT SELECT user_id FROM access_group_members WHERE group_id=g.id)
               AND NOT EXISTS (SELECT user_id FROM access_group_members WHERE group_id=g.id
                               EXCEPT SELECT user_id FROM access_group_members WHERE group_id=?1)
             ORDER BY g.created_at,g.id LIMIT 1",
        )
        .bind(group)
        .fetch_optional(pool)
        .await
        .map_err(review_error)?
    } else {
        None
    };
    Ok(json!({"members":members.len(),"rules":rules,"as_of":now,"same_members":duplicate}))
}

/// Match the native launcher inventory. Include disabled direct entries so
/// owners can migrate them before a later re-enable. No command or env reads.
pub async fn direct_integrations(pool: &DbPool) -> Result<Vec<Value>> {
    let rows: Vec<(String, String, bool)> = sqlx::query_as(
        "SELECT w.name,s.name,s.enabled FROM mcp_servers s
         JOIN workspaces w ON w.id=s.workspace_id
         WHERE s.managed=0 AND s.transport='stdio'
           AND NOT EXISTS (SELECT 1 FROM resource_access_policies p
                WHERE p.resource_kind='mcp_server' AND p.resource_id=s.id AND p.mode='enforced')
         ORDER BY w.name,s.name",
    )
    .fetch_all(pool)
    .await
    .map_err(review_error)?;
    Ok(rows.into_iter().map(|(workspace,name,enabled)| json!({"workspace":workspace,"name":name,"enabled":enabled})).collect())
}

/// Record of the latest activation still in effect, derived from immutable
/// policy revisions. Never infer that an external client has reconnected.
pub async fn reconnects(pool: &DbPool) -> Result<Vec<Value>> {
    let rows:Vec<(String,String,i64,String)>=sqlx::query_as(
        "WITH transitions AS (
           SELECT v.resource_id, v.revision, v.created_at
           FROM resource_access_policy_versions v
           JOIN resource_access_policies p ON p.resource_kind=v.resource_kind
              AND p.resource_id=v.resource_id AND p.mode='enforced'
           LEFT JOIN resource_access_policy_versions prior ON prior.resource_kind=v.resource_kind
              AND prior.resource_id=v.resource_id AND prior.revision=v.revision-1
           WHERE v.resource_kind='mcp_server' AND json_extract(v.policy_json,'$.mode')='enforced'
              AND (json_extract(prior.policy_json,'$.mode')='legacy'
                   OR (v.revision=1 AND EXISTS (
                        SELECT 1 FROM audit_log a WHERE a.action='resource_access.policy_update'
                         AND a.target='mcp_server:'||v.resource_id
                         AND json_extract(a.detail,'$.previous_revision')=0)))
        )
        SELECT w.name,s.name,t.revision,t.created_at
        FROM transitions t JOIN mcp_servers s ON s.id=t.resource_id
        JOIN workspaces w ON w.id=s.workspace_id
        WHERE t.revision=(SELECT MAX(other.revision) FROM transitions other WHERE other.resource_id=t.resource_id)
        ORDER BY t.created_at DESC,s.id"
    ).fetch_all(pool).await.map_err(review_error)?;
    Ok(rows.into_iter().map(|(workspace,name,revision,at)|json!({"workspace":workspace,"name":name,"revision":revision,"at":at})).collect())
}
