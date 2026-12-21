//! Management and effective-access queries shared by the HTTP resource editor
//! and root-only group review. The caller authorizes administrative reports.
pub mod analysis;
pub mod group_review;
use crate::ResourceAccess;
use otto_core::access::{
    feature_for, operations_for, AccessMode, AccessPolicy, AccessPreview, AccessRule,
    EffectiveAccess, ResourceKind, ResourceRef, RuleEffect, SubjectKind,
};
use otto_core::domain::{Capability, Feature, User, WorkspaceRole};
use otto_core::{Error, Id, Result};
use otto_state::{
    AwsAccountsRepo, ConnectionsRepo, DbPool, GrantsRepo, K8sClustersRepo, McpRegistryRepo,
    ResourceAccessRepo, UsersRepo, WorkspacesRepo,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
/// Validate a delegated edit against the caller's existing grantable ceiling.
/// The persisted old policy, never the submitted policy, determines authority.
fn applies(rule: &AccessRule, user: &User, groups: &HashSet<&str>) -> bool {
    match rule.subject_kind {
        SubjectKind::User => rule.subject_id == user.id,
        SubjectKind::Group => groups.contains(rule.subject_id.as_str()),
    }
}
fn covers(rule: &AccessRule, child: Option<&str>) -> bool {
    match (&rule.children, child) {
        (None, _) => true,
        (Some(children), Some(child)) => children.iter().any(|c| c == child),
        _ => false,
    }
}
pub fn validate_delegation(
    user: &User,
    groups: &[Id],
    old: &AccessPolicy,
    new: &AccessPolicy,
) -> Result<()> {
    if user.disabled {
        return Err(Error::Forbidden("account disabled".into()));
    }
    if user.is_root {
        return Ok(());
    }
    let deny = || Error::Forbidden("change exceeds your delegated access authority".into());
    if old.mode != new.mode || old.kind != new.kind || old.resource_id != new.resource_id {
        return Err(deny());
    }
    let group_set: HashSet<&str> = groups.iter().map(String::as_str).collect();
    let mut old_by_id: HashMap<&str, Vec<&AccessRule>> = HashMap::with_capacity(old.rules.len());
    let mut allow_rules: Vec<&AccessRule> = Vec::new();
    let mut deny_rules: Vec<&AccessRule> = Vec::new();
    for r in &old.rules {
        old_by_id.entry(r.id.as_str()).or_default().push(r);
        if applies(r, user, &group_set) {
            if r.effect == RuleEffect::Allow {
                allow_rules.push(r);
            } else {
                deny_rules.push(r);
            }
        }
    }
    let mut new_by_id: HashMap<&str, Vec<&AccessRule>> = HashMap::with_capacity(new.rules.len());
    for r in &new.rules {
        new_by_id.entry(r.id.as_str()).or_default().push(r);
    }
    let has = |m: &HashMap<&str, Vec<&AccessRule>>, r: &AccessRule| {
        m.get(r.id.as_str()).is_some_and(|v| v.contains(&r))
    };
    let changed = old
        .rules
        .iter()
        .filter(|r| !has(&new_by_id, r))
        .map(|r| (true, r))
        .chain(
            new.rules
                .iter()
                .filter(|r| !has(&old_by_id, r))
                .map(|r| (false, r)),
        );
    for (from_old, rule) in changed {
        if applies(rule, user, &group_set) || !rule.grantable_operations.is_empty() {
            return Err(deny());
        }
        // A delegate cannot erase a time limit or an exception review note.
        if rule.metadata.as_ref().is_some_and(|m| {
            m.change_freeze || m.expires_at.is_some() || m.note.is_some() || m.review_on.is_some()
        }) {
            return Err(deny());
        }
        if from_old && rule.effect == RuleEffect::Deny {
            return Err(deny());
        }
        if let Some(profile) = &rule.credential_connection_id {
            let kept = old_by_id.get(rule.id.as_str()).is_some_and(|v| {
                v.iter()
                    .any(|r| r.credential_connection_id.as_ref() == Some(profile))
            });
            if !kept {
                return Err(deny());
            }
        }
        let scopes: Vec<Option<&str>> = match &rule.children {
            None => vec![None],
            Some(children) => children.iter().map(|s| Some(s.as_str())).collect(),
        };
        for child in scopes {
            for op in &rule.operations {
                let authority = allow_rules
                    .iter()
                    .any(|r| covers(r, child) && r.grantable_operations.contains(op));
                let restricted = deny_rules.iter().any(|r| {
                    (covers(r, child) || child.is_none())
                        && (r.operations.contains(op)
                            || r.operations
                                .iter()
                                .any(|o| o == "manage_access" || o == "discover"))
                });
                if !authority || restricted {
                    return Err(deny());
                }
            }
        }
    }
    Ok(())
}

/// Resolve the resource before authorizing so IDs cannot cross resource families.
async fn workspace(pool: &DbPool, kind: ResourceKind, id: &Id) -> Result<Option<Id>> {
    match kind {
        ResourceKind::Connection => Ok(ConnectionsRepo::new(pool.clone())
            .get(id)
            .await?
            .workspace_id),
        ResourceKind::McpServer => Ok(None), // resolved by `page_member`
        ResourceKind::AwsAccount => {
            AwsAccountsRepo::new(pool.clone()).get(id).await?;
            Ok(None)
        }
        ResourceKind::K8sCluster => {
            K8sClustersRepo::new(pool.clone()).get(id).await?;
            Ok(None)
        }
    }
}

pub async fn page_access(
    pool: &DbPool,
    user: &User,
    kind: ResourceKind,
    id: &Id,
    operation: &str,
) -> Result<()> {
    let ws = workspace(pool, kind, id).await?;
    if user.disabled {
        return Err(Error::Forbidden("account disabled".into()));
    }
    let grants = GrantsRepo::new(pool.clone());
    grants
        .check_global(
            user,
            feature_for(kind, operation),
            Capability::View,
            "page access is disabled",
        )
        .await?;
    if kind == ResourceKind::McpServer
        && !McpRegistryRepo::new(pool.clone())
            .page_member(id, user, operation)
            .await?
    {
        return Err(Error::NotFound("resource".into()));
    }
    if kind == ResourceKind::AwsAccount {
        grants
            .check_global(
                user,
                Feature::Aws,
                Capability::View,
                "AWS page access is disabled",
            )
            .await?;
    }
    if let Some(ws) = ws {
        if WorkspacesRepo::new(pool.clone())
            .role_of(user, &ws)
            .await?
            .is_none_or(|r| r < WorkspaceRole::Viewer)
        {
            return Err(Error::NotFound("resource".into()));
        }
    }
    Ok(())
}

pub async fn management(
    pool: &DbPool,
    user: &User,
    kind: ResourceKind,
    id: &Id,
) -> Result<AccessPolicy> {
    page_access(pool, user, kind, id, "manage_access").await?;
    let policy = ResourceAccessRepo::new(pool.clone())
        .get_policy(kind, id)
        .await?;
    if !user.is_root {
        if policy.mode == AccessMode::Legacy {
            return Err(Error::Forbidden("root must configure legacy access".into()));
        }
        let access = ResourceAccess::new(pool.clone());
        let resource = ResourceRef {
            kind,
            id: id.clone(),
            child: None,
        };
        if !access.evaluate(user, &resource, "discover").await?.allowed {
            return Err(Error::NotFound("resource".into()));
        }
        access.check(user, &resource, "manage_access").await?;
    }
    Ok(policy)
}

pub async fn decisions(
    pool: &DbPool,
    user: &User,
    policy: &AccessPolicy,
    child: Option<String>,
) -> Result<EffectiveAccess> {
    let groups = ResourceAccessRepo::new(pool.clone())
        .groups_for_user(&user.id)
        .await?;
    Ok(decisions_batch(pool, user, policy, &[child], &groups)
        .await?
        .remove(0))
}

/// Membership and page/legacy ceilings are invariant across a catalogue; the
/// page gate runs once per FEATURE (2 for a connection, not one per operation).
/// Child-specific deny precedence remains in the same pure policy evaluator.
pub async fn decisions_batch(
    pool: &DbPool,
    user: &User,
    policy: &AccessPolicy,
    children: &[Option<String>],
    groups: &[Id],
) -> Result<Vec<EffectiveAccess>> {
    let mut ceilings = BTreeMap::new();
    let mut pages: Vec<((Feature, bool), Option<String>)> = Vec::new();
    let read_only = policy.kind == ResourceKind::Connection
        && ConnectionsRepo::new(pool.clone())
            .get(&policy.resource_id)
            .await?
            .read_only;
    for op in operations_for(policy.kind) {
        let feature = feature_for(policy.kind, op);
        // A shared MCP server's settings gate on its home (`page_member`).
        let key = (feature, matches!(*op, "configure" | "manage_access"));
        let mut reason = match pages.iter().find(|(k, _)| *k == key) {
            Some((_, page)) => page.clone(),
            None => page_access(pool, user, policy.kind, &policy.resource_id, op)
                .await
                .err()
                .map(|e| e.to_string()),
        };
        pages.push((key, reason.clone()));
        if reason.is_none() && policy.mode == AccessMode::Legacy && !user.is_root {
            let cap = GrantsRepo::new(pool.clone())
                .capability_of(user, feature)
                .await?;
            let need = legacy_capability(op);
            if cap < need {
                reason = Some(format!("legacy access requires {}", need.as_str()));
            }
        }
        if read_only
            && matches!(
                *op,
                "db_data" | "db_schema" | "change_execute" | "sftp_write"
            )
        {
            reason = Some("read_only".into());
        }
        ceilings.insert(*op, reason);
    }
    children
        .iter()
        .map(|child| {
            let resource = ResourceRef {
                kind: policy.kind,
                id: policy.resource_id.clone(),
                child: child.clone(),
            };
            let mut operations = BTreeMap::new();
            for op in operations_for(policy.kind) {
                let mut decision = ResourceAccess::evaluate_policy(
                    &user.id,
                    user.is_root,
                    user.disabled,
                    groups,
                    policy,
                    &resource,
                    op,
                )?;
                if let Some(Some(reason)) = ceilings.get(op) {
                    // The higher-level ceiling decides the denial. Do not
                    // mislabel an otherwise matching rule as its cause.
                    decision.matched_rule_ids.clear();
                    decision.allowed = false;
                    decision.reason = reason.clone();
                }
                operations.insert((*op).to_string(), decision);
            }
            Ok(EffectiveAccess {
                kind: policy.kind,
                resource_id: policy.resource_id.clone(),
                user_id: user.id.clone(),
                child: child.clone(),
                mode: policy.mode,
                operations,
                membership: None,
            })
        })
        .collect()
}

/// The caller's own top-level decision for one resource, or `None` when it is
/// invisible to them — the same gates, in the same order, as
/// the capabilities route (page/workspace access, then the policy's `discover`).
pub async fn own_capabilities(
    pool: &DbPool,
    user: &User,
    groups: &[Id],
    kind: ResourceKind,
    id: Id,
) -> Result<Option<EffectiveAccess>> {
    match page_access(pool, user, kind, &id, "discover").await {
        Ok(()) => {}
        Err(Error::NotFound(_) | Error::Forbidden(_)) => return Ok(None),
        Err(e) => return Err(e),
    }
    let policy = ResourceAccessRepo::new(pool.clone())
        .get_live_policy(kind, &id)
        .await?;
    let resource = ResourceRef {
        kind,
        id,
        child: None,
    };
    if !ResourceAccess::evaluate_policy(
        &user.id,
        user.is_root,
        user.disabled,
        groups,
        &policy,
        &resource,
        "discover",
    )?
    .allowed
    {
        return Ok(None);
    }
    let mut entry = decisions_batch(pool, user, &policy, &[None], groups)
        .await?
        .remove(0);
    for decision in entry.operations.values_mut() {
        decision.matched_rule_ids.clear();
    }
    Ok(Some(entry))
}

fn legacy_capability(op: &str) -> Capability {
    if matches!(
        op,
        "manage_access" | "configure" | "approve" | "change_approve"
    ) {
        Capability::Admin
    } else if matches!(
        op,
        "discover"
            | "db_browse"
            | "logs"
            | "metrics"
            | "resources_view"
            | "workloads_view"
            | "secrets_view"
            | "s3_buckets"
            | "s3_list"
            | "s3_read"
            | "sftp_read"
    ) || op.ends_with("_view")
    {
        Capability::View
    } else {
        Capability::Edit
    }
}

pub async fn compare(
    pool: &DbPool,
    actor: &User,
    old: &AccessPolicy,
    new: &AccessPolicy,
    issues: Vec<String>,
) -> Result<AccessPreview> {
    let children: BTreeSet<String> = old
        .rules
        .iter()
        .chain(&new.rules)
        .filter_map(|r| r.children.as_ref())
        .flatten()
        .cloned()
        .collect();
    let mut changes = Vec::new();
    let users = UsersRepo::new(pool.clone()).list().await?;
    let mut scopes = vec![None];
    scopes.extend(children.into_iter().map(Some));
    let repo = ResourceAccessRepo::new(pool.clone());
    for user in &users {
        let groups = repo.groups_for_user(&user.id).await?;
        let previous = decisions_batch(pool, user, old, &scopes, &groups).await?;
        let proposed = decisions_batch(pool, user, new, &scopes, &groups).await?;
        let mut child_changes = Vec::new();
        for (before, after) in previous.iter().zip(&proposed).skip(1) {
            let reduced = if previous[0].operations["manage_access"].allowed {
                analysis::reduced_ceiling(user, &groups, old, new, before.child.as_deref())
            } else {
                vec![]
            };
            child_changes.push(json!({"child":before.child,"before":before.operations,"after":after.operations,"reduced":reduced}));
        }
        let reduced = if previous[0].operations["manage_access"].allowed {
            analysis::reduced_ceiling(user, &groups, old, new, None)
        } else {
            vec![]
        };
        changes.push(json!({"user_id":user.id,"display_name":user.display_name,"before":previous[0].operations,"after":proposed[0].operations,"children":child_changes,"reduced":reduced}));
    }
    let destination = analysis::destination(pool, new, actor.is_root).await?;
    let history = if actor.is_root {
        analysis::history(pool, new, &users).await?
    } else {
        vec![]
    };
    let token = hex::encode(Sha256::digest(
        serde_json::to_vec(&(&actor.id, &destination, old, new, &changes))
            .map_err(|e| Error::Internal(e.to_string()))?,
    ));
    Ok(AccessPreview {
        token,
        revision: old.revision,
        changes,
        issues,
        destination,
        history,
        credential_scope: Vec::new(),
    })
}
