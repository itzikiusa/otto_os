use super::*;
use otto_core::access::{AccessMode, ResourceKind};

fn user() -> User {
    User {
        id: "admin".into(),
        username: "admin".into(),
        display_name: "Admin".into(),
        is_root: false,
        disabled: false,
        created_at: chrono::Utc::now(),
    }
}
fn rule(id: &str, subject: &str, operations: &[&str]) -> AccessRule {
    AccessRule {
        id: id.into(),
        subject_kind: SubjectKind::User,
        subject_id: subject.into(),
        effect: RuleEffect::Allow,
        operations: operations.iter().map(|s| (*s).into()).collect(),
        children: None,
        grantable_operations: vec![],
        credential_connection_id: None,
    }
}
fn policy() -> AccessPolicy {
    let mut authority = rule("delegation", "admin", &["discover", "manage_access"]);
    authority.grantable_operations = vec!["discover".into(), "db_query".into()];
    AccessPolicy {
        kind: ResourceKind::Connection,
        resource_id: "connection".into(),
        mode: AccessMode::Enforced,
        revision: 1,
        rules: vec![authority],
    }
}
#[test]
fn delegated_admin_cannot_grant_schema_changes_beyond_ceiling() {
    let old = policy();
    let mut proposed = old.clone();
    proposed.rules.push(rule("schema", "bob", &["db_schema"]));
    assert!(validate_delegation(&user(), &[], &old, &proposed).is_err());
}
#[test]
fn delegated_admin_cannot_grant_self_through_group_membership() {
    let old = policy();
    let mut proposed = old.clone();
    let mut grant = rule("query", "admins", &["db_query"]);
    grant.subject_kind = SubjectKind::Group;
    proposed.rules.push(grant);
    assert!(validate_delegation(&user(), &["admins".into()], &old, &proposed).is_err());
}
#[test]
fn delegated_admin_can_grant_query_to_other_user() {
    let old = policy();
    let mut proposed = old.clone();
    proposed.rules.push(rule("query", "bob", &["db_query"]));
    assert!(validate_delegation(&user(), &[], &old, &proposed).is_ok());
}
#[test]
fn delegated_admin_cannot_remove_an_existing_restriction() {
    let mut old = policy();
    let mut deny = rule("restriction", "bob", &["db_query"]);
    deny.effect = RuleEffect::Deny;
    old.rules.push(deny);
    let mut proposed = old.clone();
    proposed.rules.pop();
    assert!(validate_delegation(&user(), &[], &old, &proposed).is_err());
}
#[test]
fn child_scoped_delegation_cannot_grant_all_databases() {
    let mut old = policy();
    old.rules[0].children = Some(vec!["development".into()]);
    let mut proposed = old.clone();
    proposed.rules.push(rule("query", "bob", &["db_query"]));
    assert!(validate_delegation(&user(), &[], &old, &proposed).is_err());
}
#[test]
fn delegated_admin_cannot_disable_enforcement() {
    let old = policy();
    let mut proposed = old.clone();
    proposed.mode = AccessMode::Legacy;
    assert!(validate_delegation(&user(), &[], &old, &proposed).is_err());
}

#[derive(Clone)]
struct TestAccess(otto_state::DbPool);
impl AccessCtx for TestAccess {
    fn access_pool(&self) -> DbPool {
        self.0.clone()
    }
}
async fn setup() -> (TestAccess, User, User, Id) {
    let pool = otto_state::DbPool::from(
        sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap(),
    );
    otto_state::migrator().run(&pool).await.unwrap();
    let users = UsersRepo::new(pool.clone());
    let root = users.create("root", "hash", "Root", true).await.unwrap();
    let viewer = users
        .create("reader", "hash", "Reader", false)
        .await
        .unwrap();
    for feature in ["connections", "database"] {
        sqlx::query(
            "INSERT INTO user_feature_grants (user_id,feature,capability) VALUES (?,?,'view')",
        )
        .bind(&viewer.id)
        .bind(feature)
        .execute(&pool)
        .await
        .unwrap();
    }
    let id = otto_core::new_id();
    sqlx::query("INSERT INTO connections (id,name,kind,params_json,created_by,created_at) VALUES (?,'Test','mysql','{}',?,'2026-09-05T00:00:00Z')").bind(&id).bind(&root.id).execute(&pool).await.unwrap();
    (TestAccess(pool), root, viewer, id)
}
fn auth(user: &User) -> otto_core::auth::AuthContext {
    otto_core::auth::AuthContext {
        real_user: user.clone(),
        effective_user: user.clone(),
        scope: None,
        mcp_only: false,
        mcp_scope: None,
        mcp_internal: false,
        mcp_session_id: None,
        managed_session_id: None,
        device_id: None,
    }
}
async fn request<S: AccessCtx>(
    ctx: &S,
    user: &User,
    method: &str,
    path: &str,
    body: Value,
) -> (u16, Value) {
    use tower::ServiceExt;
    let app = api_router::<S>()
        .layer(axum::Extension(auth(user)))
        .with_state(ctx.clone());
    let response = app
        .oneshot(
            axum::http::Request::builder()
                .method(method)
                .uri(path)
                .header("content-type", "application/json")
                .body(axum::body::Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status().as_u16();
    // A batch contains up to 1000 complete decision records; the single-item
    // harness's 1 MiB cap is not the route's response contract.
    let cap = if path.ends_with("/capabilities/batch") {
        8 * 1024 * 1024
    } else {
        1024 * 1024
    };
    let bytes = axum::body::to_bytes(response.into_body(), cap)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}
#[tokio::test]
async fn resource_management_is_private_and_effective_access_is_scoped() {
    let (ctx, root, viewer, id) = setup().await;
    let repo = ResourceAccessRepo::new(ctx.0.clone());
    let mut p = repo
        .get_policy(ResourceKind::Connection, &id)
        .await
        .unwrap();
    let mut grant = rule("reader", &viewer.id, &["discover", "db_query"]);
    grant.children = Some(vec!["finance".into()]);
    p.rules.push(grant);
    repo.put_policy(&p, p.revision, &actor(&auth(&root)))
        .await
        .unwrap();
    let base = format!("/access/connection/{id}");
    assert_eq!(
        request(&ctx, &viewer, "GET", &base, Value::Null).await.0,
        403
    );
    let (status, body) = request(
        &ctx,
        &viewer,
        "GET",
        &format!("{base}/capabilities?child=finance"),
        Value::Null,
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(body["operations"]["db_query"]["allowed"], true);
    assert_eq!(
        body["operations"]["db_query"]["matched_rule_ids"],
        json!([])
    );
    let (_, body) = request(
        &ctx,
        &viewer,
        "GET",
        &format!("{base}/capabilities?child=payroll"),
        Value::Null,
    )
    .await;
    assert_eq!(body["operations"]["db_query"]["allowed"], false);
    assert_eq!(
        request(
            &ctx,
            &viewer,
            "POST",
            "/access/groups",
            json!({"name":"escalate"})
        )
        .await
        .0,
        403
    );
    assert_eq!(
        request(
            &ctx,
            &root,
            "GET",
            "/access/connection/missing",
            Value::Null
        )
        .await
        .0,
        404
    );
}
#[tokio::test]
async fn activation_requires_current_preview_and_stale_saves_conflict() {
    let (ctx, root, _, id) = setup().await;
    let repo = ResourceAccessRepo::new(ctx.0.clone());
    let mut p = repo
        .get_policy(ResourceKind::Connection, &id)
        .await
        .unwrap();
    p.mode = AccessMode::Legacy;
    let base = format!("/access/connection/{id}");
    assert_eq!(
        request(&ctx, &root, "PUT", &base, json!({"policy":p}))
            .await
            .0,
        409
    );
    let (status, preview) = request(
        &ctx,
        &root,
        "POST",
        &format!("{base}/preview"),
        json!({"policy":p}),
    )
    .await;
    assert_eq!(status, 200);
    let body = json!({"policy":p,"preview_token":preview["token"]});
    assert_eq!(
        request(&ctx, &root, "PUT", &base, body.clone()).await.0,
        200
    );
    assert_eq!(request(&ctx, &root, "PUT", &base, body).await.0, 409);
}

#[derive(Clone)]
struct FailedRetirement(DbPool);
impl AccessCtx for FailedRetirement {
    fn access_pool(&self) -> DbPool {
        self.0.clone()
    }
    fn retire_mcp<'a>(
        &'a self,
        _id: &'a Id,
        apply: bool,
    ) -> otto_core::auth::BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            if apply {
                Err(Error::Conflict("launcher is not writable".into()))
            } else {
                Ok(())
            }
        })
    }
}
#[tokio::test]
async fn failed_direct_launcher_retirement_does_not_activate_policy() {
    let (base, root, _, _) = setup().await;
    let ws = otto_state::WorkspacesRepo::new(base.0.clone())
        .create("MCP", "/tmp", &root.id)
        .await
        .unwrap();
    let server = otto_state::McpServersRepo::new(base.0.clone())
        .create(otto_state::NewMcpServer {
            workspace_id: ws.id,
            name: "retirement".into(),
            command: "mock".into(),
            args: vec![],
            env: Default::default(),
            enabled: true,
            created_by: root.id.clone(),
        })
        .await
        .unwrap();
    let repo = ResourceAccessRepo::new(base.0.clone());
    let mut policy = repo
        .get_policy(ResourceKind::McpServer, &server.id)
        .await
        .unwrap();
    policy.mode = AccessMode::Legacy;
    let old = repo
        .put_policy(&policy, policy.revision, &actor(&auth(&root)))
        .await
        .unwrap();
    let mut proposed = old.clone();
    proposed.mode = AccessMode::Enforced;
    let ctx = FailedRetirement(base.0);
    let path = format!("/access/mcp_server/{}", server.id);
    let (status, preview) = request(
        &ctx,
        &root,
        "POST",
        &format!("{path}/preview"),
        serde_json::json!({"policy":proposed}),
    )
    .await;
    assert_eq!(status, 200);
    let (status, _) = request(
        &ctx,
        &root,
        "PUT",
        &path,
        serde_json::json!({"policy":proposed,"preview_token":preview["token"]}),
    )
    .await;
    assert_eq!(status, 409);
    let actual = repo
        .get_policy(ResourceKind::McpServer, &server.id)
        .await
        .unwrap();
    assert_eq!(actual, old, "failed cleanup must not publish enforcement");
}

#[tokio::test]
async fn capabilities_batch_preserves_child_denials_and_bounds() {
    let (ctx, root, viewer, id) = setup().await;
    let repo = ResourceAccessRepo::new(ctx.0.clone());
    let mut policy = repo
        .get_policy(ResourceKind::Connection, &id)
        .await
        .unwrap();
    let mut grant = rule("reader", &viewer.id, &["discover", "db_query"]);
    grant.children = Some(vec!["finance".into()]);
    policy.rules.push(grant);
    repo.put_policy(&policy, policy.revision, &actor(&auth(&root)))
        .await
        .unwrap();
    let url = format!("/access/connection/{id}/capabilities/batch");
    let (status, rows) = request(
        &ctx,
        &viewer,
        "POST",
        &url,
        json!({"children":["finance", "payroll"]}),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(rows[0]["operations"]["db_query"]["allowed"], true);
    assert_eq!(rows[1]["operations"]["db_query"]["allowed"], false);
    assert_eq!(
        rows[0]["operations"]["db_query"]["matched_rule_ids"],
        json!([])
    );
    let (status, boundary) = request(
        &ctx,
        &root,
        "POST",
        &url,
        json!({"children": vec!["finance"; 1000]}),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(boundary.as_array().unwrap().len(), 1000);
    let bytes = serde_json::to_vec(&boundary).unwrap().len();
    assert!(
        bytes <= 8 * 1024 * 1024,
        "bounded catalogue response: {bytes} bytes"
    );
    eprintln!("1000 connection capability entries: {bytes} response bytes");
    let (_, single) = request(
        &ctx,
        &root,
        "GET",
        &format!("/access/connection/{id}/capabilities?child=finance"),
        Value::Null,
    )
    .await;
    assert!(boundary
        .as_array()
        .unwrap()
        .iter()
        .all(|entry| entry == &single));
    assert_eq!(
        request(
            &ctx,
            &root,
            "POST",
            &url,
            json!({"children": vec!["finance"; 1001]})
        )
        .await
        .0,
        400
    );
    // A newly disabled account cannot use the batch endpoint as an access bypass.
    let mut disabled = viewer.clone();
    disabled.disabled = true;
    assert_eq!(
        request(
            &ctx,
            &disabled,
            "POST",
            &url,
            json!({"children":["finance"]})
        )
        .await
        .0,
        403
    );
}

/// One request answers a whole page of top-level rows, each entry identical
/// to its single GET; a resource the caller cannot see is `null`, not an error
/// for the whole batch.
#[tokio::test]
async fn resources_capabilities_batch_matches_single_checks() {
    let (ctx, root, viewer, id) = setup().await;
    let url = "/access/connection/capabilities/batch";
    let (status, rows) = request(
        &ctx,
        &root,
        "POST",
        url,
        json!({"ids":[id, "missing-connection", id]}),
    )
    .await;
    assert_eq!(status, 200);
    let (single_status, single) = request(
        &ctx,
        &root,
        "GET",
        &format!("/access/connection/{id}/capabilities"),
        Value::Null,
    )
    .await;
    assert_eq!(single_status, 200);
    assert_eq!(rows[0], single, "same decision as the single route");
    assert_eq!(rows[1], Value::Null, "invisible resource");
    assert_eq!(rows[2], single, "input order");
    // Where the single route hides a resource (404), the batch says null.
    let hidden = request(
        &ctx,
        &viewer,
        "GET",
        &format!("/access/connection/{id}/capabilities"),
        Value::Null,
    )
    .await
    .0;
    let (_, viewer_rows) = request(&ctx, &viewer, "POST", url, json!({ "ids": [id] })).await;
    assert_eq!(hidden, 404);
    assert_eq!(viewer_rows, json!([null]));
    let (status, _) = request(&ctx, &viewer, "POST", url, json!({"ids": vec!["x"; 1001]})).await;
    assert_eq!(status, 400);
    let mut disabled = viewer.clone();
    disabled.disabled = true;
    assert_eq!(
        request(&ctx, &disabled, "POST", url, json!({"ids":[id]}))
            .await
            .0,
        403
    );
}

#[test]
fn perf_guard_validate_delegation_scales_linearly_on_large_policy() {
    let delegate = User {
        id: "delegate-user".into(),
        username: "delegate".into(),
        display_name: "Delegate".into(),
        is_root: false,
        disabled: false,
        created_at: chrono::Utc::now(),
    };
    let mut old_rules = Vec::with_capacity(2_001);
    old_rules.push(AccessRule {
        id: "r-grantor".into(),
        subject_kind: SubjectKind::User,
        subject_id: delegate.id.clone(),
        effect: RuleEffect::Allow,
        operations: vec!["manage_access".into(), "db_query".into()],
        grantable_operations: vec!["db_query".into()],
        children: None,
        credential_connection_id: None,
    });
    for i in 0..2_000 {
        old_rules.push(AccessRule {
            id: format!("r-u-{i}"),
            subject_kind: SubjectKind::User,
            subject_id: format!("other-{i}"),
            effect: RuleEffect::Allow,
            operations: vec!["db_query".into()],
            grantable_operations: vec![],
            children: Some(vec![format!("db_{}", i % 20)]),
            credential_connection_id: None,
        });
    }
    let old = AccessPolicy {
        kind: ResourceKind::Connection,
        resource_id: "conn-1".into(),
        mode: AccessMode::Enforced,
        revision: 1,
        rules: old_rules,
    };
    let mut new = old.clone();
    new.rules.push(AccessRule {
        id: "r-added".into(),
        subject_kind: SubjectKind::User,
        subject_id: "new-user".into(),
        effect: RuleEffect::Allow,
        operations: vec!["db_query".into()],
        grantable_operations: vec![],
        children: Some(vec!["db_1".into()]),
        credential_connection_id: None,
    });
    let started = std::time::Instant::now();
    validate_delegation(&delegate, &[], &old, &new).unwrap();
    assert!(
        started.elapsed() < std::time::Duration::from_millis(200),
        "validate_delegation on 2001 rules took {:?}",
        started.elapsed()
    );
}
