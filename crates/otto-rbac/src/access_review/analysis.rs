//! Management-only context for saved decisions and revision previews.
use super::*;

pub async fn membership(
    pool: &DbPool,
    user: &User,
    policy: &AccessPolicy,
    show_workspace_names: bool,
) -> Result<Option<String>> {
    let id = &policy.resource_id;
    let ws = if policy.kind == ResourceKind::McpServer {
        Some(
            McpRegistryRepo::new(pool.clone())
                .get(id)
                .await?
                .workspace_id,
        )
    } else {
        workspace(pool, policy.kind, id).await?
    };
    let Some(ws) = ws else {
        return Ok(None);
    };
    let role = WorkspacesRepo::new(pool.clone()).role_of(user, &ws).await?;
    Ok(Some(if user.is_root {
        "Administrator through root access".into()
    } else if ws == otto_core::domain::SCRATCH_WORKSPACE_ID {
        "Editor through the shared Scratch workspace".into()
    } else if let Some(role) = role {
        format!("Direct workspace member · {}", role.as_str())
    } else if policy.kind == ResourceKind::McpServer {
        let shared = McpRegistryRepo::new(pool.clone())
            .reach_workspaces(id, &user.id)
            .await?;
        if shared.is_empty() {
            "No workspace membership".into()
        } else if show_workspace_names {
            // A delegate may manage the server without access to every
            // workspace sharing it. Only root may see those other names.
            let spaces = WorkspacesRepo::new(pool.clone());
            let mut names = Vec::with_capacity(shared.len());
            for ws in shared {
                names.push(spaces.get(&ws).await?.name);
            }
            names.sort();
            format!("Shared for use only through {}", names.join(", "))
        } else {
            "Available through a shared workspace for use only".into()
        }
    } else {
        "No workspace membership".into()
    }))
}

// A display label, never an input to network routing. Reject login strings,
// paths, queries and options, including credentials embedded in an authority.
fn endpoint(host: &str, port: Option<u16>) -> Option<String> {
    if !otto_core::network_profiles::valid_host(host) {
        return None;
    }
    Some(match port {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    })
}
fn origin(url: &str) -> Option<String> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let authority = rest.split(['/', '?', '#']).next()?;
    if let Some((host, port)) = authority.rsplit_once(':') {
        if !authority.ends_with(']') {
            return endpoint(host, Some(port.parse().ok()?));
        }
    }
    endpoint(authority, None)
}

// Keep routing configuration in the token. Only root sees the additional
// endpoint label. Never display URLs, arguments, environment values or paths.
pub async fn destination(pool: &DbPool, policy: &AccessPolicy, root: bool) -> Result<String> {
    let id = &policy.resource_id;
    let (name, label, identity) = match policy.kind {
        ResourceKind::Connection => {
            let repo = ConnectionsRepo::new(pool.clone());
            let c = repo.get(id).await?;
            let mut profiles = BTreeMap::new();
            for profile in policy
                .rules
                .iter()
                .filter_map(|r| r.credential_connection_id.as_ref())
            {
                if !profiles.contains_key(profile) {
                    let identity = match repo.get(profile).await {
                        Ok(p) => json!([p.kind, p.params, p.secret_ref, p.read_only]),
                        Err(Error::NotFound(_)) => Value::Null,
                        Err(e) => return Err(e),
                    };
                    profiles.insert(profile.clone(), identity);
                }
            }
            (
                c.name,
                c.params["host"].as_str().and_then(|host| {
                    endpoint(
                        host,
                        c.params["port"]
                            .as_u64()
                            .and_then(|port| u16::try_from(port).ok()),
                    )
                }),
                json!([
                    c.kind,
                    c.workspace_id,
                    c.environment,
                    c.params,
                    c.secret_ref,
                    c.read_only,
                    profiles
                ]),
            )
        }
        ResourceKind::McpServer => {
            let s = McpRegistryRepo::new(pool.clone()).get(id).await?;
            (
                s.name,
                s.url
                    .as_deref()
                    .and_then(origin)
                    .or_else(|| (s.transport == "stdio").then(|| "Local stdio".to_string())),
                json!([
                    s.workspace_id,
                    s.transport,
                    s.updated_at,
                    s.managed,
                    s.enabled,
                    s.command,
                    s.args,
                    s.url
                ]),
            )
        }
        ResourceKind::AwsAccount => {
            let a = AwsAccountsRepo::new(pool.clone()).get(id).await?;
            (
                a.name,
                a.identity
                    .as_ref()
                    .and_then(|i| i["account"].as_str())
                    .filter(|id| id.len() == 12 && id.bytes().all(|b| b.is_ascii_digit()))
                    .map(|id| format!("AWS {id} · {}", a.region)),
                json!([
                    a.profile,
                    a.region,
                    a.auth_mode,
                    a.params,
                    a.identity,
                    a.environment,
                    a.secret_ref
                ]),
            )
        }
        ResourceKind::K8sCluster => {
            let k = K8sClustersRepo::new(pool.clone()).get(id).await?;
            (
                k.name,
                endpoint(&k.context_name, None),
                json!([
                    k.context_name,
                    k.kubeconfig_path,
                    k.aws_account_id,
                    k.default_namespace,
                    k.params,
                    k.environment
                ]),
            )
        }
    };
    let version = hex::encode(Sha256::digest(identity.to_string().as_bytes()));
    Ok(match label {
        Some(label) if root => format!("{name} · {label} · {id} · {version}"),
        _ => format!("{name} · {id} · {version}"),
    })
}

/// Changes to grant ceilings can occur without changes to the holder's own
/// operations. Compare the union across direct and inherited allow rules.
pub(super) fn reduced_ceiling(
    user: &User,
    groups: &[Id],
    old: &AccessPolicy,
    new: &AccessPolicy,
    child: Option<&str>,
) -> Vec<String> {
    if user.disabled || user.is_root || old.mode != AccessMode::Enforced {
        return vec![];
    }
    let groups = groups.iter().map(String::as_str).collect();
    let ceiling = |p: &AccessPolicy| {
        let mut allowed = BTreeSet::new();
        if p.mode != AccessMode::Enforced {
            return allowed;
        }
        for rule in &p.rules {
            if rule.effect == RuleEffect::Allow
                && applies(rule, user, &groups)
                && covers(rule, child)
            {
                allowed.extend(rule.grantable_operations.iter().cloned());
            }
        }
        for rule in &p.rules {
            if rule.effect == RuleEffect::Deny
                && applies(rule, user, &groups)
                && (child.is_none() || covers(rule, child))
            {
                if rule
                    .operations
                    .iter()
                    .any(|op| matches!(op.as_str(), "discover" | "manage_access"))
                {
                    allowed.clear();
                }
                for op in &rule.operations {
                    allowed.remove(op);
                }
            }
        }
        allowed
    };
    ceiling(old).difference(&ceiling(new)).cloned().collect()
}

/// Replay the resource axis only. A downstream failure or a different MCP
/// policy must never be labelled as a historical resource refusal.
pub(super) async fn history(
    pool: &DbPool,
    candidate: &AccessPolicy,
    users: &[User],
) -> Result<Vec<Value>> {
    if candidate.kind != ResourceKind::McpServer {
        return Ok(vec![]);
    }
    let rows: Vec<(String, String, Option<String>, String, String, bool)> = sqlx::query_as(
        "SELECT caller_user_id,tool,caller_session_id,decision,created_at,ok
         FROM mcp_call_log WHERE server_id=? AND direction='outbound' AND caller_user_id IS NOT NULL
           AND created_at>=? AND dry_run=0 ORDER BY created_at DESC,id DESC LIMIT 200",
    )
    .bind(&candidate.resource_id)
    .bind((chrono::Utc::now() - chrono::Duration::days(30)).to_rfc3339())
    .fetch_all(pool)
    .await
    .map_err(|e| Error::Internal(format!("access history: {e}")))?;
    let repo = ResourceAccessRepo::new(pool.clone());
    let mut memberships = HashMap::new();
    let mut events = vec![];
    for (uid, tool, session, decision, created_at, ok) in rows {
        let Some(user) = users.iter().find(|u| u.id == uid) else {
            continue;
        };
        if !memberships.contains_key(&uid) {
            memberships.insert(uid.clone(), repo.groups_for_user(&uid).await?);
        }
        let resource = ResourceRef {
            kind: candidate.kind,
            id: candidate.resource_id.clone(),
            child: Some(tool.clone()),
        };
        let access = ResourceAccess::evaluate_policy(
            &user.id,
            user.is_root,
            user.disabled,
            &memberships[&uid],
            candidate,
            &resource,
            "invoke",
        )?;
        events.push(json!({"user_id":uid,"session_id":session,"tool":tool,"decision":decision,"at":created_at,
            "succeeded":ok && matches!(decision.as_str(),"allowed" | "approved" | "auto_approved"),"would_allow":access.allowed}));
    }
    Ok(events)
}
