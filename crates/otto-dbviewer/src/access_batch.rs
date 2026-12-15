//! Batch connection authorization for cross-connection endpoints (`GET /db/history`).
//!
//! Loads all enforced connection policies and the caller's live user record,
//! global `Database` grant, and access group memberships ONCE (2 SQLite queries
//! total for any number of global connections) and evaluates every candidate
//! connection purely in memory via [`ResourceAccess::evaluate_policy`].

use std::collections::{HashMap, HashSet};

use otto_core::access::{AccessPolicy, ResourceKind};
use otto_core::domain::{Capability, Connection, User, WorkspaceRole};
use otto_core::{Error, Id, Result};
use otto_rbac::resource_access::ResourceAccess;
use otto_state::resource_access::ResourceAccessRepo;
use otto_state::{DbPool, WorkspacesRepo};
use sqlx::Row as _;

use crate::http::DbViewerCtx;

/// Preloaded authorization state for filtering a slice of candidate connections
/// against `discover` + `db_query` + `WorkspaceRole::Viewer`.
pub(crate) struct HistoryAccessBatch {
    enforced_policies: HashMap<Id, AccessPolicy>,
    /// Live DB user state (loaded once when `pool` is present and needed).
    fresh_user_id: Id,
    fresh_user_active: bool,
    fresh_user_is_root: bool,
    fresh_has_db_view: bool,
    fresh_groups: Vec<Id>,
    /// Caller's `Database::View` eligibility for unenforced global connections.
    global_has_db_view: bool,
    /// Cached `ctx.roles().check(user, ws, WorkspaceRole::Viewer)` per unique workspace id.
    ws_viewer: HashMap<Id, bool>,
    /// Cached `WorkspacesRepo::role_of(fresh_user, ws).is_some()` per unique enforced workspace id.
    enforced_ws_member: HashMap<Id, bool>,
}

impl HistoryAccessBatch {
    /// Load caller state and enforced connection policies once for `candidates`.
    pub(crate) async fn load(
        ctx: &dyn DbViewerCtx,
        user: &User,
        candidates: &[Connection],
    ) -> Result<Self> {
        let mut batch = Self {
            enforced_policies: HashMap::new(),
            fresh_user_id: user.id.clone(),
            fresh_user_active: false,
            fresh_user_is_root: false,
            fresh_has_db_view: false,
            fresh_groups: Vec::new(),
            global_has_db_view: user.is_root,
            ws_viewer: HashMap::new(),
            enforced_ws_member: HashMap::new(),
        };
        if candidates.is_empty() {
            return Ok(batch);
        }

        let Some(pool) = ctx.pool() else {
            // Test-only DbViewerCtx with no live pool: legacy behaviour (root-only
            // for global connections; workspace role via `ctx.roles()`).
            batch.load_workspace_roles(ctx, user, candidates).await;
            return Ok(batch);
        };

        // Query 1: load every currently enforced connection policy in one indexed join.
        batch.enforced_policies = ResourceAccessRepo::new(pool.clone())
            .enforced_policies(ResourceKind::Connection)
            .await?;

        let any_enforced = candidates
            .iter()
            .any(|c| batch.enforced_policies.contains_key(&c.id));
        let any_global = candidates.iter().any(|c| c.workspace_id.is_none());

        // Query 2: load fresh user active/root flags, global Database grant, and
        // group memberships in a single SQLite statement.
        if any_enforced || (any_global && !user.is_root) {
            load_caller_row(&pool, user, &mut batch).await?;
        }

        batch.load_workspace_roles(ctx, user, candidates).await;

        // If any enforced candidate is workspace-scoped, verify fresh-user workspace
        // membership once per distinct workspace id (matches `access::current_user_with_cache`).
        if any_enforced && batch.fresh_user_active {
            let enforced_workspaces: HashSet<&Id> = candidates
                .iter()
                .filter(|c| batch.enforced_policies.contains_key(&c.id))
                .filter_map(|c| c.workspace_id.as_ref())
                .collect();
            if !enforced_workspaces.is_empty() {
                let mut fresh_user = user.clone();
                fresh_user.is_root = batch.fresh_user_is_root;
                fresh_user.disabled = !batch.fresh_user_active;
                let ws_repo = WorkspacesRepo::new(pool);
                for ws in enforced_workspaces {
                    let is_member = ws_repo
                        .role_of(&fresh_user, ws)
                        .await
                        .ok()
                        .flatten()
                        .is_some();
                    batch.enforced_ws_member.insert(ws.clone(), is_member);
                }
            }
        }

        Ok(batch)
    }

    async fn load_workspace_roles(
        &mut self,
        ctx: &dyn DbViewerCtx,
        user: &User,
        candidates: &[Connection],
    ) {
        let workspaces: HashSet<&Id> = candidates
            .iter()
            .filter_map(|c| c.workspace_id.as_ref())
            .collect();
        for ws in workspaces {
            let ok = ctx
                .roles()
                .check(user, ws, WorkspaceRole::Viewer)
                .await
                .is_ok();
            self.ws_viewer.insert(ws.clone(), ok);
        }
    }

    /// Evaluate whether `conn` passes both `check_conn_role(..., Viewer)` and
    /// `authorize(conn.id, user.id, None, "db_query")` purely in memory.
    pub(crate) fn allows_history(&self, conn: &Connection) -> bool {
        let ws_or_global_ok = match &conn.workspace_id {
            Some(ws) => self.ws_viewer.get(ws).copied().unwrap_or(false),
            None => self.global_has_db_view,
        };
        if !ws_or_global_ok {
            return false;
        }
        let Some(policy) = self.enforced_policies.get(&conn.id) else {
            // Legacy (unenforced) connection: `authorize(..., "db_query")` always allows.
            return true;
        };
        if !self.fresh_user_active || !self.fresh_has_db_view {
            return false;
        }
        if let Some(ws) = &conn.workspace_id {
            if !self.enforced_ws_member.get(ws).copied().unwrap_or(false) {
                return false;
            }
        }
        let target = crate::access::target(&conn.id, None);
        let discover_ok = ResourceAccess::evaluate_policy(
            &self.fresh_user_id,
            self.fresh_user_is_root,
            false,
            &self.fresh_groups,
            policy,
            &target,
            "discover",
        )
        .is_ok_and(|d| d.allowed);
        if !discover_ok {
            return false;
        }
        ResourceAccess::evaluate_policy(
            &self.fresh_user_id,
            self.fresh_user_is_root,
            false,
            &self.fresh_groups,
            policy,
            &target,
            "db_query",
        )
        .is_ok_and(|d| d.allowed)
    }
}

async fn load_caller_row(pool: &DbPool, user: &User, batch: &mut HistoryAccessBatch) -> Result<()> {
    let row = sqlx::query(
        "SELECT u.is_root,
                u.disabled,
                (SELECT capability FROM user_feature_grants
                  WHERE user_id = u.id AND feature = 'database' LIMIT 1) AS db_cap,
                (SELECT json_group_array(group_id) FROM access_group_members
                  WHERE user_id = u.id) AS groups_json
           FROM users u
          WHERE u.id = ?",
    )
    .bind(&user.id)
    .fetch_optional(pool)
    .await
    .map_err(|e| Error::Internal(format!("batch history caller auth: {e}")))?;

    let Some(row) = row else {
        batch.fresh_user_active = false;
        batch.fresh_has_db_view = false;
        if !user.is_root {
            batch.global_has_db_view = false;
        }
        return Ok(());
    };

    let is_root = row.get::<i64, _>("is_root") != 0;
    let disabled = row.get::<i64, _>("disabled") != 0;
    let db_cap_raw: Option<String> = row.get("db_cap");
    let db_cap = match db_cap_raw {
        None => Capability::None,
        Some(s) => Capability::parse(&s)
            .ok_or_else(|| Error::Internal(format!("bad capability value '{s}'")))?,
    };
    let groups_json: String = row.get("groups_json");
    let groups: Vec<Id> = if is_root || disabled {
        Vec::new()
    } else {
        serde_json::from_str(&groups_json).unwrap_or_default()
    };

    batch.fresh_user_active = !disabled;
    batch.fresh_user_is_root = is_root;
    batch.fresh_has_db_view = is_root || db_cap >= Capability::View;
    batch.global_has_db_view = user.is_root || db_cap >= Capability::View;
    batch.fresh_groups = groups;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use otto_core::access::{AccessActor, AccessMode, AccessRule, RuleEffect, SubjectKind};
    use otto_core::auth::RoleChecker;
    use otto_core::domain::{ConnectionKind, Environment, Feature};
    use otto_core::secrets::SecretStore;
    use otto_state::connections::NewConnection;
    use otto_state::{ConnectionsRepo, DbExplorerRepo, GrantsRepo, UsersRepo};
    use serde_json::json;

    use crate::http::DbViewerCtx;
    use crate::service::DbViewerService;

    struct NoopSecrets;
    impl SecretStore for NoopSecrets {
        fn put(&self, _: &str, _: &str) -> Result<()> {
            Ok(())
        }
        fn get(&self, _: &str) -> Result<Option<String>> {
            Ok(None)
        }
        fn delete(&self, _: &str) -> Result<()> {
            Ok(())
        }
    }

    struct AllowRoles;
    impl RoleChecker for AllowRoles {
        fn check<'a>(
            &'a self,
            _user: &'a User,
            _ws_id: &'a Id,
            _min: WorkspaceRole,
        ) -> otto_core::auth::BoxFuture<'a, Result<()>> {
            Box::pin(async { Ok(()) })
        }
    }

    struct TestCtx {
        db: Arc<DbViewerService>,
        roles: Arc<dyn RoleChecker>,
        pool: DbPool,
    }

    impl DbViewerCtx for TestCtx {
        fn db(&self) -> &Arc<DbViewerService> {
            &self.db
        }
        fn roles(&self) -> &Arc<dyn RoleChecker> {
            &self.roles
        }
        fn pool(&self) -> Option<DbPool> {
            Some(self.pool.clone())
        }
    }

    #[tokio::test]
    async fn perf_guard_db_history_batch_auth_64_enforced_conns_matches_serial_and_uses_2_ops() {
        let dir = tempfile::tempdir().unwrap();
        let pool = otto_state::open(&dir.path().join("otto.db")).await.unwrap();
        let users = UsersRepo::new(pool.clone());
        let root = users.create("root", "Root", "hash", true).await.unwrap();
        let alice = users.create("alice", "Alice", "hash", false).await.unwrap();
        GrantsRepo::new(pool.clone())
            .set_grants(&alice.id, &[(Feature::Database, Capability::View)])
            .await
            .unwrap();

        let ra = ResourceAccessRepo::new(pool.clone());
        let actor = AccessActor {
            real_user_id: root.id.clone(),
            effective_user_id: None,
        };
        let group = ra.create_group("db-readers", None, &actor).await.unwrap();
        ra.add_group_member(&group.id, &alice.id, &actor)
            .await
            .unwrap();

        let conns_repo = ConnectionsRepo::new(pool.clone());
        let mut conns = Vec::with_capacity(64);
        for i in 0..64 {
            let c = conns_repo
                .create(NewConnection {
                    workspace_id: None,
                    name: format!("mysql-{i:02}"),
                    kind: ConnectionKind::Mysql,
                    params: json!({"host": "127.0.0.1", "port": 3306}),
                    secret_ref: None,
                    first_command: None,
                    section_id: None,
                    environment: Environment::Staging,
                    read_only: true,
                    created_by: root.id.clone(),
                })
                .await
                .unwrap();
            let rules = if i % 2 == 0 {
                vec![AccessRule {
                    id: format!("allow-{i}"),
                    subject_kind: SubjectKind::Group,
                    subject_id: group.id.clone(),
                    effect: RuleEffect::Allow,
                    operations: vec!["discover".into(), "db_query".into()],
                    children: None,
                    grantable_operations: vec![],
                    credential_connection_id: None,
                }]
            } else {
                vec![AccessRule {
                    id: format!("discover-only-{i}"),
                    subject_kind: SubjectKind::Group,
                    subject_id: group.id.clone(),
                    effect: RuleEffect::Allow,
                    operations: vec!["discover".into()],
                    children: None,
                    grantable_operations: vec![],
                    credential_connection_id: None,
                }]
            };
            let cur_rev = ra
                .get_policy(ResourceKind::Connection, &c.id)
                .await
                .unwrap()
                .revision;
            let policy = AccessPolicy {
                kind: ResourceKind::Connection,
                resource_id: c.id.clone(),
                mode: AccessMode::Enforced,
                revision: cur_rev,
                rules,
            };
            ra.put_policy(&policy, cur_rev, &actor).await.unwrap();
            conns.push(c);
        }

        let svc = Arc::new(DbViewerService::new(
            conns_repo,
            Arc::new(NoopSecrets),
            DbExplorerRepo::new(pool.clone()),
        ));
        let ctx = TestCtx {
            db: svc,
            roles: Arc::new(AllowRoles),
            pool: pool.clone(),
        };

        // Measure BEFORE (serial per-connection authorize + check_conn_role equivalent).
        let before_ops_start = pool.op_count();
        let mut serial_allowed = Vec::new();
        for c in &conns {
            let ok = crate::http::check_conn_role(&ctx, &alice, c, WorkspaceRole::Viewer)
                .await
                .is_ok()
                && ctx
                    .db()
                    .authorize(&c.id, &alice.id, None, "db_query")
                    .await
                    .is_ok();
            if ok {
                serial_allowed.push(c.id.clone());
            }
        }
        let before_ops = pool.op_count() - before_ops_start;

        // Measure AFTER (batched HistoryAccessBatch).
        let after_ops_start = pool.op_count();
        let batch = HistoryAccessBatch::load(&ctx, &alice, &conns)
            .await
            .unwrap();
        let batch_allowed: Vec<Id> = conns
            .iter()
            .filter(|c| batch.allows_history(c))
            .map(|c| c.id.clone())
            .collect();
        let after_ops = pool.op_count() - after_ops_start;

        assert_eq!(batch_allowed.len(), 32);
        assert_eq!(batch_allowed, serial_allowed);
        assert!(
            after_ops <= 3,
            "expected <= 3 SQLite ops for 64 connections, got {after_ops}"
        );
        eprintln!(
            "[IC-2] 64 enforced connections (non-root): serial_ops={before_ops} -> batch_ops={after_ops} ({:.1}x reduction)",
            before_ops as f64 / after_ops.max(1) as f64
        );

        // Also verify root allows all 64 in <= 3 ops.
        let root_ops_start = pool.op_count();
        let root_batch = HistoryAccessBatch::load(&ctx, &root, &conns).await.unwrap();
        let root_count = conns
            .iter()
            .filter(|c| root_batch.allows_history(c))
            .count();
        let root_ops = pool.op_count() - root_ops_start;
        assert_eq!(root_count, 64);
        assert!(root_ops <= 3, "expected <= 3 ops for root, got {root_ops}");
    }
}
