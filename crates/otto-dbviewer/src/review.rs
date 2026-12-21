//! Database change review and independent authorization.
pub mod annotations;
pub mod drift;
pub mod overlaps;
pub mod queue;
mod recovery;
pub mod rehearsal;
use otto_core::access::{AccessMode, ResourceKind, ResourceRef};
use otto_core::auth::AuthContext;
use otto_core::domain::{Capability, ConnectionKind, Feature, User, WorkspaceRole};
use otto_core::{Error, Result};
use otto_rbac::resource_access::ResourceAccess;
use otto_state::database_changes::{
    ChangeInput, ChangeTarget, DatabaseChange, DatabaseChangesRepo,
};
use otto_state::{ConnectionsRepo, GrantsRepo, ResourceAccessRepo, UsersRepo, WorkspacesRepo};

pub fn token_gate(auth: &AuthContext) -> Result<()> {
    // MCP tools do not expose this workflow yet. Do not let a scoped MCP or
    // session token use the REST route as an alternate approval channel.
    if auth.scope.is_some() || auth.mcp_only || auth.mcp_scope.is_some() || auth.mcp_internal {
        return Err(Error::Forbidden(
            "database review requires an unrestricted interactive or API identity".into(),
        ));
    }
    Ok(())
}
pub fn normalize(mut input: ChangeInput) -> Result<ChangeInput> {
    input.title = input.title.trim().to_owned();
    if input.title.is_empty()
        || input.title.len() > 200
        || input.description.len() > 16_384
        || input.script.trim().is_empty()
        || input.script.len() > 262_144
    {
        return Err(Error::Invalid("provide a title (1–200 characters), script (up to 256 KiB), and description (up to 16 KiB)".into()));
    }
    if input.targets.is_empty() || input.targets.len() > 20 {
        return Err(Error::Invalid(
            "select between 1 and 20 database targets".into(),
        ));
    }
    for target in &mut input.targets {
        let node = target
            .node
            .trim()
            .strip_prefix("db:")
            .unwrap_or(target.node.trim());
        if target.connection_id.is_empty()
            || node.is_empty()
            || node.len() > 128
            || node.contains('/')
            || node.contains(':')
            || node.chars().any(char::is_control)
        {
            return Err(Error::Invalid(
                "each target must identify one database, without table or schema paths".into(),
            ));
        }
        target.node = format!("db:{node}");
    }
    input
        .targets
        .sort_by(|a, b| (&a.connection_id, &a.node).cmp(&(&b.connection_id, &b.node)));
    if input.targets.windows(2).any(|p| p[0] == p[1]) {
        return Err(Error::Invalid("duplicate database target".into()));
    }
    Ok(input)
}
fn child(target: &ChangeTarget) -> &str {
    target.node.strip_prefix("db:").unwrap_or(&target.node)
}
pub async fn authorize_targets(
    pool: &otto_state::DbPool,
    user: &User,
    targets: &[ChangeTarget],
    op: &str,
) -> Result<()> {
    let user = UsersRepo::new(pool.clone()).get(&user.id).await?;
    if user.disabled {
        return Err(Error::Forbidden("account disabled".into()));
    }
    let grants = GrantsRepo::new(pool.clone());
    grants
        .check_global(
            &user,
            Feature::Database,
            Capability::View,
            "Database page access required",
        )
        .await?;
    let access = ResourceAccess::new(pool.clone());
    for target in targets {
        let conn = ConnectionsRepo::new(pool.clone())
            .get(&target.connection_id)
            .await?;
        if !matches!(conn.kind, ConnectionKind::Mysql | ConnectionKind::Postgres) {
            return Err(Error::Invalid(
                "reviewed changes support MySQL and PostgreSQL connections".into(),
            ));
        }
        let mode = ResourceAccessRepo::new(pool.clone())
            .get_policy(ResourceKind::Connection, &conn.id)
            .await?
            .mode;
        let mut min_role = WorkspaceRole::Viewer;
        if mode == AccessMode::Legacy {
            let min = match op {
                "change_submit" => Capability::Edit,
                "change_approve" | "change_execute" => Capability::Admin,
                _ => Capability::View,
            };
            min_role = match min {
                Capability::Admin => WorkspaceRole::Admin,
                Capability::Edit => WorkspaceRole::Editor,
                _ => WorkspaceRole::Viewer,
            };
            grants
                .check_global(
                    &user,
                    Feature::Database,
                    min,
                    "legacy connection requires the corresponding Database capability",
                )
                .await?;
        }
        if let Some(ws) = &conn.workspace_id {
            let role = WorkspacesRepo::new(pool.clone()).role_of(&user, ws).await?;
            if role.is_none_or(|r| r < min_role) {
                return Err(Error::NotFound("database change target".into()));
            }
        }
        if mode == AccessMode::Enforced {
            let resource = ResourceRef {
                kind: ResourceKind::Connection,
                id: conn.id.clone(),
                child: Some(child(target).to_owned()),
            };
            if !access.evaluate(&user, &resource, "discover").await?.allowed {
                return Err(Error::NotFound("database change target".into()));
            }
            access.check(&user, &resource, op).await?;
        }
    }
    Ok(())
}
pub fn author(change: &DatabaseChange, auth: &AuthContext) -> Result<()> {
    if auth.effective_user.id != change.author_id {
        return Err(Error::Forbidden(
            "only the author can revise, validate, or submit this change".into(),
        ));
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn targets_are_canonical_and_cannot_alias_the_lock() {
        let input = ChangeInput {
            title: " test ".into(),
            description: String::new(),
            script: "ALTER TABLE t ADD a int".into(),
            targets: vec![
                ChangeTarget {
                    connection_id: "c".into(),
                    node: "db:test".into(),
                },
                ChangeTarget {
                    connection_id: "c".into(),
                    node: "test".into(),
                },
            ],
        };
        assert!(normalize(input).is_err());
    }
    #[tokio::test]
    async fn change_permissions_intersect_page_workspace_and_direct_denies() {
        use otto_core::access::{AccessActor, AccessRule, RuleEffect, SubjectKind};
        use otto_core::domain::Environment;
        use otto_state::NewConnection;
        let dir = tempfile::tempdir().unwrap();
        let pool = otto_state::open(&dir.path().join("access.db"))
            .await
            .unwrap();
        let user = UsersRepo::new(pool.clone())
            .create("member", "hash", "Member", false)
            .await
            .unwrap();
        let conn = ConnectionsRepo::new(pool.clone())
            .create(NewConnection {
                workspace_id: None,
                name: "DB".into(),
                kind: ConnectionKind::Mysql,
                params: serde_json::json!({"host":"localhost"}),
                secret_ref: None,
                first_command: None,
                section_id: None,
                environment: Environment::Prod,
                read_only: false,
                created_by: user.id.clone(),
            })
            .await
            .unwrap();
        let repo = ResourceAccessRepo::new(pool.clone());
        let mut policy = repo
            .get_policy(ResourceKind::Connection, &conn.id)
            .await
            .unwrap();
        policy.rules = vec![AccessRule {
            id: "grant".into(),
            subject_kind: SubjectKind::User,
            subject_id: user.id.clone(),
            effect: RuleEffect::Allow,
            operations: vec!["discover".into(), "change_submit".into()],
            children: Some(vec!["shop".into()]),
            grantable_operations: vec![],
            credential_connection_id: None,
            metadata: None,
        }];
        let actor = AccessActor {
            real_user_id: user.id.clone(),
            effective_user_id: None,
        };
        policy = repo
            .put_policy(&policy, policy.revision, &actor)
            .await
            .unwrap();
        let target = vec![ChangeTarget {
            connection_id: conn.id.clone(),
            node: "db:shop".into(),
        }];
        assert!(
            authorize_targets(&pool, &user, &target, "change_submit")
                .await
                .is_err(),
            "page permission remains mandatory"
        );
        sqlx::query("INSERT INTO user_feature_grants(user_id,feature,capability) VALUES(?,'database','view')").bind(&user.id).execute(&pool).await.unwrap();
        assert!(
            authorize_targets(&pool, &user, &target, "change_submit")
                .await
                .is_ok(),
            "resource submit does not require global Edit"
        );
        assert!(authorize_targets(&pool, &user, &target, "change_execute")
            .await
            .is_err());
        assert!(authorize_targets(
            &pool,
            &user,
            &[ChangeTarget {
                connection_id: conn.id.clone(),
                node: "db:hidden".into()
            }],
            "change_submit"
        )
        .await
        .is_err());
        let mut deny = policy.rules[0].clone();
        deny.id = "deny".into();
        deny.effect = RuleEffect::Deny;
        deny.operations = vec!["change_submit".into()];
        policy.rules.push(deny);
        repo.put_policy(&policy, policy.revision, &actor)
            .await
            .unwrap();
        assert!(authorize_targets(&pool, &user, &target, "change_submit")
            .await
            .is_err());
        policy = repo
            .get_policy(ResourceKind::Connection, &conn.id)
            .await
            .unwrap();
        policy.rules.pop();
        repo.put_policy(&policy, policy.revision, &actor)
            .await
            .unwrap();
        sqlx::query("INSERT INTO workspaces(id,name,root_path,created_at) VALUES('foreign','Foreign','/tmp',datetime('now'))").execute(&pool).await.unwrap();
        sqlx::query("UPDATE connections SET workspace_id='foreign' WHERE id=?")
            .bind(&conn.id)
            .execute(&pool)
            .await
            .unwrap();
        assert!(
            authorize_targets(&pool, &user, &target, "change_submit")
                .await
                .is_err(),
            "resource grant cannot widen workspace membership"
        );
    }
}
