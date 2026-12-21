use super::*;
use otto_core::access::{AccessMode, AccessRule, ResourceKind, RuleEffect, SubjectKind};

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
        metadata: None,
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
/// This fixture has a single SQLite connection. Include changes to every
/// table so even a write that leaves the visible status unchanged is caught.
async fn total_changes(ctx: &TestAccess) -> i64 {
    sqlx::query_scalar("SELECT total_changes()")
        .fetch_one(&ctx.0)
        .await
        .unwrap()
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
    request_as(ctx, auth(user), method, path, body).await
}
async fn request_as<S: AccessCtx>(
    ctx: &S,
    identity: AuthContext,
    method: &str,
    path: &str,
    body: Value,
) -> (u16, Value) {
    let app = api_router::<S>()
        .layer(axum::Extension(identity))
        .with_state(ctx.clone());
    request_json(app, method, path, body).await
}
async fn request_json(app: Router, method: &str, path: &str, body: Value) -> (u16, Value) {
    use tower::ServiceExt;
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
    let (base, root, viewer, _) = setup().await;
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
    sqlx::query("UPDATE mcp_servers SET managed=0 WHERE id=?")
        .bind(&server.id)
        .execute(&base.0)
        .await
        .unwrap();
    let ctx = FailedRetirement(base.0.clone());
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
    let queue = "/access/groups/review";
    let (_, report) = request(&ctx, &root, "GET", queue, Value::Null).await;
    assert_eq!(report["reconnect"], json!([]));
    assert_eq!(report["direct"][0]["name"], "retirement");
    // Fixture a completed activation in the isolated repository. A later
    // policy edit should keep the earlier transition timestamp and revision.
    let activated = repo
        .put_policy(&proposed, old.revision, &actor(&auth(&root)))
        .await
        .unwrap();
    repo.put_policy(&activated, activated.revision, &actor(&auth(&root)))
        .await
        .unwrap();
    // After enforcement, the review is still private and cannot modify
    // the current policy, even when the reader requests the same report.
    let before = total_changes(&base).await;
    let (status, denied) = request(&ctx, &viewer, "GET", queue, Value::Null).await;
    assert_eq!(status, 403);
    assert!(denied.get("reconnect").is_none());
    let (status, report) = request(&ctx, &root, "GET", queue, Value::Null).await;
    assert_eq!(status, 200);
    assert_eq!(total_changes(&base).await, before);
    assert_eq!(report["direct"], json!([]));
    assert_eq!(report["reconnect"][0]["revision"], activated.revision);
    assert_eq!(report["reconnect"][0]["name"], "retirement");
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
        metadata: None,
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
            metadata: None,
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
        metadata: None,
    });
    let started = std::time::Instant::now();
    validate_delegation(&delegate, &[], &old, &new).unwrap();
    assert!(
        started.elapsed() < std::time::Duration::from_millis(200),
        "validate_delegation on 2001 rules took {:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn membership_review_keeps_overlapping_denies_and_rejects_stale_tokens() {
    let (ctx, root, viewer, id) = setup().await;
    let repo = ResourceAccessRepo::new(ctx.0.clone());
    let actor = actor(&auth(&root));
    let ops = repo.create_group("Ops", None, &actor).await.unwrap();
    let readers = repo.create_group("Readers", None, &actor).await.unwrap();
    repo.add_group_member(&ops.id, &viewer.id, &actor)
        .await
        .unwrap();
    let mut policy = repo
        .get_policy(ResourceKind::Connection, &id)
        .await
        .unwrap();
    let mut grant = rule("new", &readers.id, &["discover", "db_query", "db_schema"]);
    grant.subject_kind = SubjectKind::Group;
    let mut deny = rule("existing", &ops.id, &["db_schema"]);
    deny.subject_kind = SubjectKind::Group;
    deny.children = Some(vec!["billing".into()]);
    deny.effect = RuleEffect::Deny;
    policy.rules = vec![grant, deny];
    let mut saved = repo
        .put_policy(&policy, policy.revision, &actor)
        .await
        .unwrap();
    let path = format!("/access/groups/{}/members/{}", readers.id, viewer.id);
    let preview = format!("{path}?add=true");
    assert_eq!(request(&ctx, &root, "PUT", &path, json!({})).await.0, 409);
    assert_eq!(
        request(&ctx, &viewer, "GET", &preview, Value::Null).await.0,
        403
    );
    let (status, impact) = request(&ctx, &root, "GET", &preview, Value::Null).await;
    assert_eq!(status, 200, "{impact}");
    let scopes = impact["targets"][0]["scopes"].as_array().unwrap();
    let billing = scopes.iter().find(|s| s["child"] == "billing").unwrap();
    assert!(billing["gained"]
        .as_array()
        .unwrap()
        .contains(&json!("db_query")));
    assert_eq!(billing["denied"], json!(["db_schema"]));
    assert!(repo.group_members(&readers.id).await.unwrap().is_empty());
    let save = format!("{path}?preview_token={}", impact["token"].as_str().unwrap());
    assert_eq!(request(&ctx, &viewer, "PUT", &save, json!({})).await.0, 403);
    saved.rules[0].operations.push("db_export".into());
    repo.put_policy(&saved, saved.revision, &actor)
        .await
        .unwrap();
    assert_eq!(request(&ctx, &root, "PUT", &save, json!({})).await.0, 409);
    assert!(repo.group_members(&readers.id).await.unwrap().is_empty());
    let (_, fresh) = request(&ctx, &root, "GET", &preview, Value::Null).await;
    let save = format!("{path}?preview_token={}", fresh["token"].as_str().unwrap());
    assert_eq!(request(&ctx, &root, "PUT", &save, json!({})).await.0, 204);
    assert_eq!(
        repo.group_members(&readers.id).await.unwrap(),
        vec![viewer.id.clone()]
    );
    let path = format!("/access/groups/{}", ops.id);
    let review = format!("{path}?deletion=true");
    assert_eq!(
        request(&ctx, &root, "DELETE", &path, Value::Null).await.0,
        409
    );
    assert_eq!(
        request(&ctx, &viewer, "GET", &review, Value::Null).await.0,
        403
    );
    let (status, impact) = request(&ctx, &root, "GET", &review, Value::Null).await;
    assert_eq!(status, 200, "{impact}");
    let scopes = impact["members"][0]["targets"][0]["scopes"]
        .as_array()
        .unwrap();
    assert!(scopes
        .iter()
        .any(|s| s["child"] == "billing" && s["gained"] == json!(["db_schema"])));
    let save = format!("{path}?preview_token={}", impact["token"].as_str().unwrap());
    repo.remove_group_member(&readers.id, &viewer.id, &actor)
        .await
        .unwrap();
    assert_eq!(
        request(&ctx, &root, "DELETE", &save, Value::Null).await.0,
        409
    );
    assert_eq!(repo.get_group(&ops.id).await.unwrap(), ops);
}

#[tokio::test]
async fn policy_preview_is_bound_to_connection_destination() {
    let (ctx, root, viewer, id) = setup().await;
    let repo = ResourceAccessRepo::new(ctx.0.clone());
    let mut policy = repo
        .get_policy(ResourceKind::Connection, &id)
        .await
        .unwrap();
    policy
        .rules
        .push(rule("reader", &viewer.id, &["discover", "db_query"]));
    let path = format!("/access/connection/{id}");
    sqlx::query("UPDATE connections SET params_json=? WHERE id=?")
        .bind(r#"{"host":"original.invalid","port":3306,"user":"private-user"}"#)
        .bind(&id)
        .execute(&ctx.0)
        .await
        .unwrap();
    let (status, preview) = request(
        &ctx,
        &root,
        "POST",
        &format!("{path}/preview"),
        json!({"policy":policy}),
    )
    .await;
    assert_eq!(status, 200, "{preview}");
    let initial = preview["destination"].as_str().unwrap();
    assert!(initial.contains("original.invalid:3306"));
    assert!(!initial.contains("private-user"));
    assert_eq!(
        request(&ctx, &root, "PUT", &path, json!({"policy":policy}))
            .await
            .0,
        409
    );
    sqlx::query("UPDATE connections SET params_json=? WHERE id=?")
        .bind(r#"{"host":"fixture.invalid"}"#)
        .bind(&id)
        .execute(&ctx.0)
        .await
        .unwrap();
    let (status, _) = request(
        &ctx,
        &root,
        "PUT",
        &path,
        json!({"policy":policy,"preview_token":preview["token"]}),
    )
    .await;
    assert_eq!(status, 409);
    let (_, next) = request(
        &ctx,
        &root,
        "POST",
        &format!("{path}/preview"),
        json!({"policy":policy}),
    )
    .await;
    assert!(next["destination"]
        .as_str()
        .unwrap()
        .contains("fixture.invalid"));
    assert_ne!(next["token"], preview["token"]);

    assert_eq!(
        repo.get_policy(ResourceKind::Connection, &id)
            .await
            .unwrap()
            .revision,
        policy.revision
    );
}

#[test]
fn locked_keychain_is_not_an_absent_grant_or_a_key_disclosure() {
    let issue = credential_issue(&Error::Internal(
        "keychain get 'private-ref': locked".into(),
    ));
    assert!(issue.contains("locked"));
    assert!(!issue.contains("private-ref"));
    assert!(!credential_issue(&Error::Forbidden("no_matching_allow".into())).contains("locked"));
}

#[tokio::test]
async fn queue_is_private_and_flags_missing_reviewers_and_frozen_executors() {
    let (ctx, root, viewer, id) = setup().await;
    let repo = ResourceAccessRepo::new(ctx.0.clone());
    let mut policy = repo
        .get_policy(ResourceKind::Connection, &id)
        .await
        .unwrap();
    let mut deny = rule("freeze", &viewer.id, &["change_execute"]);
    deny.effect = RuleEffect::Deny;
    deny.metadata = Some(otto_core::access::RuleMetadata {
        change_freeze: true,
        ..Default::default()
    });
    policy.rules.push(deny);
    repo.put_policy(&policy, policy.revision, &actor(&auth(&root)))
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO connections (id,name,kind,params_json,created_by,created_at,environment)
        VALUES ('ledger','Ledger','mysql','{}',?,'2026-09-05T00:00:00Z','prod')",
    )
    .bind(&viewer.id)
    .execute(&ctx.0)
    .await
    .unwrap();
    let targets = json!([{"connection_id":id,"node":"db:app"},
        {"connection_id":"ledger","node":"db:ledger"}]);
    sqlx::query("INSERT INTO database_changes(id,author_id,real_author_id,title,script,targets_json,status,executor_id,created_at,updated_at)
        VALUES('pending',?,?,'fixture','private fixture text',?,'awaiting_review',?,'2026-10-11','2026-10-11')")
        .bind(&root.id).bind(&root.id).bind(targets.to_string()).bind(&viewer.id).execute(&ctx.0).await.unwrap();
    let before = total_changes(&ctx).await;
    let path = "/access/groups/review";
    assert_eq!(
        request(&ctx, &viewer, "GET", path, Value::Null).await.0,
        403
    );
    let (status, report) = request(&ctx, &root, "GET", path, Value::Null).await;
    assert_eq!(status, 200, "{report}");
    assert_eq!(total_changes(&ctx).await, before);
    let targets = report["pending"][0]["resources"].as_array().unwrap();
    assert_eq!(targets.len(), 2);
    assert_eq!(targets[0]["owner"], "root");
    assert_eq!(targets[0]["environment"], "dev");
    assert_eq!(targets[1]["owner"], "reader");
    assert_eq!(targets[1]["environment"], "prod");
    assert_eq!(report["pending"][0]["eligible"], false);
    assert_eq!(report["pending"][0]["resources"][0]["freeze"], true);
    assert!(!report.to_string().contains("private fixture text"));
    assert_eq!(report["more"], false);
    let (status, page) = request(
        &ctx,
        &root,
        "GET",
        "/access/groups/review?cursor=%5B%222026-10-11%22%2C%22pending%22%5D",
        Value::Null,
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(page["pending"], json!([]));
    assert_eq!(
        request(
            &ctx,
            &root,
            "GET",
            "/access/groups/review?cursor=invalid",
            Value::Null
        )
        .await
        .0,
        400
    );
}

#[tokio::test]
async fn team_review_human_root_only_handles_removed_resources() {
    let (ctx, root, viewer, id) = setup().await;
    let repo = ResourceAccessRepo::new(ctx.0.clone());
    let actor = actor(&auth(&root));
    let team = repo.create_group("Ops", None, &actor).await.unwrap();
    repo.add_group_member(&team.id, &viewer.id, &actor)
        .await
        .unwrap();
    let peer = repo
        .create_group("Retain team", None, &actor)
        .await
        .unwrap();
    let path = format!("/access/groups/{}", team.id);
    let (_, initial) = request(&ctx, &root, "GET", &path, Value::Null).await;
    assert!(initial["same_members"].is_null());
    repo.add_group_member(&peer.id, &viewer.id, &actor)
        .await
        .unwrap();
    let (_, unused) = request(&ctx, &root, "GET", &path, Value::Null).await;
    assert_eq!(unused["same_members"], "Retain team");
    let mut policy = repo
        .get_policy(ResourceKind::Connection, &id)
        .await
        .unwrap();
    let mut grant = rule("grant", &team.id, &["discover", "db_query"]);
    grant.subject_kind = SubjectKind::Group;
    grant.children = Some(vec!["private-child".into()]);
    grant.metadata = Some(otto_core::access::RuleMetadata {
        note: Some("private-note".into()),
        ..Default::default()
    });
    policy.rules.push(grant);
    let saved = repo
        .put_policy(&policy, policy.revision, &actor)
        .await
        .unwrap();
    // Model a historical orphan without deleting a fixture or disabling triggers.
    let orphan = AccessPolicy {
        resource_id: "missing".into(),
        revision: 1,
        ..saved.clone()
    };
    sqlx::query(
        "INSERT INTO resource_access_policies(resource_kind,resource_id,mode,revision,updated_at)
        VALUES('connection','missing','enforced',1,'2026-01-01')",
    )
    .execute(&ctx.0)
    .await
    .unwrap();
    sqlx::query("INSERT INTO resource_access_policy_versions(resource_kind,resource_id,revision,policy_json,actor_user_id,created_at)
        VALUES('connection','missing',1,?,?,'2026-01-01')")
        .bind(serde_json::to_string(&orphan).unwrap()).bind(&root.id).execute(&ctx.0).await.unwrap();

    assert_eq!(
        request(&ctx, &viewer, "GET", &path, Value::Null).await.0,
        403
    );
    let (status, review) = request(&ctx, &root, "GET", &path, Value::Null).await;
    assert_eq!(status, 200, "{review}");
    assert_eq!(review["members"], 1);
    assert!(review["same_members"].is_null());
    let rules = review["rules"].as_array().unwrap();
    assert_eq!(rules.len(), 2);
    assert!(rules.iter().any(|r| r["name"] == "Removed resource"));
    assert!(rules.iter().all(|r| r["children"] == 1));
    let raw = review.to_string();
    for private in ["private-note", "private-child", &viewer.id, &team.id] {
        assert!(!raw.contains(private));
    }
    assert_eq!(repo.get_group(&team.id).await.unwrap(), team);
    assert_eq!(repo.group_members(&team.id).await.unwrap(), vec![viewer.id]);
    assert_eq!(
        repo.get_policy(ResourceKind::Connection, &id)
            .await
            .unwrap(),
        saved
    );
    assert_eq!(
        repo.get_policy(ResourceKind::Connection, &"missing".into())
            .await
            .unwrap(),
        orphan
    );
}

#[tokio::test]
async fn annotated_policy_round_trip_and_delegation_preview_are_admin_only() {
    let (ctx, root, viewer, id) = setup().await;
    let repo = ResourceAccessRepo::new(ctx.0.clone());
    let mut policy = repo
        .get_policy(ResourceKind::Connection, &id)
        .await
        .unwrap();
    let mut manager = rule(
        "delegated",
        &viewer.id,
        &["discover", "manage_access", "db_query"],
    );
    manager.grantable_operations = vec!["db_query".into()];
    policy.rules.push(manager);
    let mut child = rule("limited", &viewer.id, &["db_data"]);
    child.grantable_operations = vec!["db_data".into()];
    child.children = Some(vec!["billing".into()]);
    policy.rules.push(child);
    let mut saved = repo
        .put_policy(&policy, policy.revision, &actor(&auth(&root)))
        .await
        .unwrap();
    let path = format!("/access/connection/{id}");
    let mut legacy = saved.clone();
    legacy.mode = AccessMode::Legacy;
    let (status, impact) = request(
        &ctx,
        &root,
        "POST",
        &format!("{path}/preview"),
        json!({"policy":legacy}),
    )
    .await;
    assert_eq!(status, 200, "{impact}");
    let change = impact["changes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["user_id"] == viewer.id)
        .unwrap();
    assert_eq!(change["reduced"], json!(["db_query"]));
    assert_eq!(change["children"][0]["child"], "billing");
    assert_eq!(
        change["children"][0]["reduced"],
        json!(["db_data", "db_query"])
    );

    saved.rules[1].grantable_operations.clear();
    saved.rules[0].grantable_operations.clear();
    saved.rules[0].metadata = Some(otto_core::access::RuleMetadata {
        preset_id: Some("copied".into()),
        note: Some("review after maintenance".into()),
        review_on: chrono::NaiveDate::from_ymd_opt(2027, 2, 1),
        ..Default::default()
    });
    let body = json!({"policy":saved});
    assert_eq!(
        request(&ctx, &viewer, "PUT", &path, body.clone()).await.0,
        403
    );
    assert_eq!(
        repo.get_policy(ResourceKind::Connection, &id)
            .await
            .unwrap()
            .revision,
        saved.revision
    );
    let (status, impact) = request(&ctx, &root, "POST", &format!("{path}/preview"), body).await;
    assert_eq!(status, 200, "{impact}");
    let changes = impact["changes"].as_array().unwrap();
    let change = changes.iter().find(|c| c["user_id"] == viewer.id).unwrap();
    assert_eq!(change["reduced"], json!(["db_query"]));
    let (status, updated) = request(
        &ctx,
        &root,
        "PUT",
        &path,
        json!({"policy":saved,"preview_token":impact["token"]}),
    )
    .await;
    assert_eq!(status, 200, "{updated}");
    let (_, reloaded) = request(&ctx, &viewer, "GET", &path, Value::Null).await;
    assert_eq!(reloaded, updated);
    assert_eq!(updated["rules"][0]["metadata"]["preset_id"], "copied");
    let detail:String=sqlx::query_scalar("SELECT detail FROM audit_log WHERE action='resource_access.policy_update' AND user_id=? AND target=? AND json_extract(detail,'$.revision')=?")
        .bind(&root.id).bind(format!("connection:{id}")).bind(updated["revision"].as_i64().unwrap()).fetch_one(&ctx.0).await.unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&detail).unwrap()["policy"],
        updated
    );
    let mut changed = updated.clone();
    changed["rules"][0]["metadata"]["note"] = json!("delegate edit");
    assert_eq!(
        request(&ctx, &viewer, "PUT", &path, json!({"policy":changed}))
            .await
            .0,
        403
    );
    assert_eq!(
        request(&ctx, &root, "GET", &path, Value::Null).await.1,
        updated
    );
    assert_eq!(updated["rules"][0]["metadata"]["review_on"], "2027-02-01");
    assert_eq!(
        updated["rules"][0]["metadata"]["note"],
        "review after maintenance"
    );
}

#[tokio::test]
async fn temporary_grant_expires_between_live_and_automated_checks_without_reconnect() {
    let (ctx, root, viewer, id) = setup().await;
    let repo = ResourceAccessRepo::new(ctx.0.clone());
    let mut policy = repo
        .get_policy(ResourceKind::Connection, &id)
        .await
        .unwrap();
    let mut timed = rule("window", &viewer.id, &["discover", "db_query"]);
    let expiry = chrono::Utc::now() + chrono::Duration::seconds(2);
    timed.metadata = Some(otto_core::access::RuleMetadata {
        expires_at: Some(expiry),
        ..Default::default()
    });
    policy.rules.push(timed);
    let saved = repo
        .put_policy(&policy, policy.revision, &actor(&auth(&root)))
        .await
        .unwrap();
    let checker = ResourceAccess::new(ctx.0.clone());
    let target = ResourceRef {
        kind: ResourceKind::Connection,
        id: id.clone(),
        child: Some("app".into()),
    };
    let automation = AuthContext::automation(&viewer, "workflow");
    checker.check(&viewer, &target, "db_query").await.unwrap();
    checker
        .check(&automation.effective_user, &target, "db_query")
        .await
        .unwrap();
    tokio::time::sleep((expiry - chrono::Utc::now()).to_std().unwrap_or_default()).await;
    for user in [&viewer, &automation.effective_user] {
        assert!(matches!(
            checker.check(user, &target, "db_query").await,
            Err(Error::Forbidden(_))
        ));
        assert!(
            !checker
                .preview(user, &saved, &target, "db_query")
                .await
                .unwrap()
                .allowed
        );
    }
    checker.check(&root, &target, "db_query").await.unwrap();
    assert_eq!(
        repo.get_policy(ResourceKind::Connection, &id)
            .await
            .unwrap(),
        saved
    );
}

#[tokio::test]
async fn preview_replays_only_outbound_history_and_never_returns_payloads() {
    let (ctx, root, viewer, _) = setup().await;
    let ws = otto_state::WorkspacesRepo::new(ctx.0.clone())
        .create("Local fixture", "/tmp", &root.id)
        .await
        .unwrap();
    let server = otto_state::McpServersRepo::new(ctx.0.clone())
        .create(otto_state::NewMcpServer {
            workspace_id: ws.id,
            name: "fixture".into(),
            command: "mock".into(),
            args: vec![],
            env: Default::default(),
            enabled: true,
            created_by: root.id.clone(),
        })
        .await
        .unwrap();
    let repo = ResourceAccessRepo::new(ctx.0.clone());
    let old = repo
        .get_policy(ResourceKind::McpServer, &server.id)
        .await
        .unwrap();
    let mut proposed = old.clone();
    let mut grant = rule("tools", &viewer.id, &["discover", "invoke"]);
    grant.children = Some(vec!["read".into()]);
    proposed.rules.push(grant);
    for (tool, direction, uid, session, decision, ok) in [
        (
            "read",
            "outbound",
            &viewer.id,
            Some("agent-1"),
            "auto_approved",
            true,
        ),
        (
            "edit",
            "outbound",
            &viewer.id,
            Some("agent-2"),
            "approved",
            true,
        ),
        ("diagnose", "outbound", &viewer.id, None, "allowed", false),
        (
            "owner",
            "outbound",
            &root.id,
            Some("agent-1"),
            "denied",
            false,
        ),
        ("hidden", "inbound", &viewer.id, None, "approved", true),
    ] {
        sqlx::query("INSERT INTO mcp_call_log(id,server_id,tool,direction,caller_user_id,caller_session_id,args_redacted_json,decision,error,ok,created_at)
            VALUES (?,?,?,?,?,?,'private-argument',?,'private-error',?,?)")
            .bind(tool).bind(&server.id).bind(tool).bind(direction).bind(uid)
            .bind(session).bind(decision).bind(ok)
            .bind(chrono::Utc::now().to_rfc3339()).execute(&ctx.0).await.unwrap();
    }
    let before = total_changes(&ctx).await;
    let path = format!("/access/mcp_server/{}/preview", server.id);
    let body = json!({"policy":proposed});
    let (status, denied) = request(&ctx, &viewer, "POST", &path, body.clone()).await;
    assert!(matches!(status, 403 | 404));
    assert!(denied.get("history").is_none());
    let (status, report) = request(&ctx, &root, "POST", &path, body).await;
    assert_eq!(status, 200, "{report}");
    let history = report["history"].as_array().unwrap();
    assert_eq!(total_changes(&ctx).await, before);
    assert_eq!(history.len(), 4);
    assert!(!history.iter().any(|e| e["tool"] == "hidden"));
    let event = |name: &str| history.iter().find(|e| e["tool"] == name).unwrap();
    assert_eq!(event("read")["user_id"], viewer.id);
    assert_eq!(event("read")["session_id"], "agent-1");
    assert_eq!(event("read")["succeeded"], true);
    assert_eq!(event("edit")["session_id"], "agent-2");
    assert_eq!(event("edit")["succeeded"], true);
    assert_eq!(event("diagnose")["succeeded"], false);
    assert!(event("diagnose")["session_id"].is_null());
    assert_eq!(event("owner")["user_id"], root.id);
    assert_eq!(event("owner")["session_id"], "agent-1");
    assert_eq!(event("owner")["succeeded"], false);
    assert!(history
        .iter()
        .any(|e| e["tool"] == "read" && e["would_allow"] == true));
    assert!(history
        .iter()
        .any(|e| e["tool"] == "edit" && e["would_allow"] == false));
    assert!(!report.to_string().contains("private-"));
    assert_eq!(
        repo.get_policy(ResourceKind::McpServer, &server.id)
            .await
            .unwrap(),
        old
    );
}

#[tokio::test]
async fn root_subjects_distinguish_missing_profile_and_leave_policy_untouched() {
    let (ctx, root, viewer, id) = setup().await;
    let repo = ResourceAccessRepo::new(ctx.0.clone());
    let mut policy = repo
        .get_policy(ResourceKind::Connection, &id)
        .await
        .unwrap();
    let manager = UsersRepo::new(ctx.0.clone())
        .create("manager", "hash", "Manager", false)
        .await
        .unwrap();
    sqlx::query("INSERT INTO user_feature_grants (user_id,feature,capability) VALUES (?, 'connections','view')").bind(&manager.id).execute(&ctx.0).await.unwrap();
    policy
        .rules
        .push(rule("manager", &manager.id, &["discover", "manage_access"]));
    let mut grant = rule("profile", &viewer.id, &["discover", "db_query"]);
    grant.credential_connection_id = Some("missing".into());
    policy.rules.push(grant);
    // Fixture a historical reference without removing a live connection.
    policy.revision += 1;
    sqlx::query("INSERT INTO resource_access_policy_versions(resource_kind,resource_id,revision,policy_json,actor_user_id,created_at)
        VALUES('connection',?,?,?,?,'2026-01-01')")
        .bind(&id).bind(policy.revision).bind(serde_json::to_string(&policy).unwrap()).bind(&root.id).execute(&ctx.0).await.unwrap();
    sqlx::query("UPDATE resource_access_policies SET revision=? WHERE resource_kind='connection' AND resource_id=?")
        .bind(policy.revision).bind(&id).execute(&ctx.0).await.unwrap();
    let path = format!("/access/connection/{id}/subjects");
    assert_eq!(
        request(&ctx, &viewer, "GET", &path, Value::Null).await.0,
        403
    );
    let (status, report) = request(&ctx, &root, "GET", &path, Value::Null).await;
    assert_eq!(status, 200, "{report}");
    assert_eq!(report["missing_profiles"], json!(["missing"]));
    let (status, restricted) = request(&ctx, &manager, "GET", &path, Value::Null).await;
    assert_eq!(status, 200, "{restricted}");
    assert_eq!(restricted["missing_profiles"], json!([]));
    assert_eq!(
        repo.get_policy(ResourceKind::Connection, &id)
            .await
            .unwrap(),
        policy
    );
}

#[tokio::test]
async fn protected_effective_endpoint_explains_winning_rule_and_ceiling() {
    let (ctx, root, viewer, id) = setup().await;
    let repo = ResourceAccessRepo::new(ctx.0.clone());
    let mut policy = repo
        .get_policy(ResourceKind::Connection, &id)
        .await
        .unwrap();
    let grant = rule("reader", &viewer.id, &["discover", "db_query", "db_data"]);
    let mut named = rule("named", &viewer.id, &["db_export"]);
    named.children = Some(vec!["billing".into()]);
    let mut denied = rule("denied", &viewer.id, &["db_query"]);
    denied.effect = RuleEffect::Deny;
    denied.children = named.children.clone();
    policy.rules = vec![grant, named, denied];
    let saved = repo
        .put_policy(&policy, policy.revision, &actor(&auth(&root)))
        .await
        .unwrap();
    let endpoint = format!("/access/connection/{id}/effective");
    let limited = format!("{endpoint}?user_id={}&child=billing", viewer.id);
    let admin = format!("{endpoint}?user_id={}&child=billing", root.id);
    let (status, read) = request(&ctx, &root, "GET", &admin, Value::Null).await;
    assert_eq!(status, 200, "{read}");
    assert_eq!(read["operations"]["db_query"]["allowed"], true);
    let (status, read) = request(&ctx, &root, "GET", &limited, Value::Null).await;
    assert_eq!(status, 200, "{read}");
    assert_eq!(read["operations"]["db_query"]["allowed"], false);
    assert_eq!(
        read["operations"]["db_query"]["matched_rule_ids"],
        json!(["denied"])
    );
    assert_eq!(
        request(&ctx, &viewer, "GET", &admin, Value::Null).await.0,
        403
    );
    let target = ResourceRef {
        kind: policy.kind,
        id: id.clone(),
        child: Some("billing".into()),
    };
    assert!(matches!(
        ResourceAccess::new(ctx.0.clone())
            .check(&viewer, &target, "db_query")
            .await,
        Err(Error::Forbidden(_))
    ));
    let future = format!("{endpoint}?user_id={}&child=new_db", viewer.id);
    let (_, read) = request(&ctx, &root, "GET", &future, Value::Null).await;
    assert_eq!(read["operations"]["db_query"]["allowed"], true);
    assert_eq!(read["operations"]["db_export"]["allowed"], false);
    sqlx::query("UPDATE connections SET read_only=1 WHERE id=?")
        .bind(&id)
        .execute(&ctx.0)
        .await
        .unwrap();
    let (_, read) = request(&ctx, &root, "GET", &future, Value::Null).await;
    assert_eq!(read["operations"]["db_data"]["allowed"], false);
    assert_eq!(read["operations"]["db_data"]["reason"], "read_only");
    assert_eq!(read["operations"]["db_data"]["matched_rule_ids"], json!([]));
    assert_eq!(repo.get_policy(policy.kind, &id).await.unwrap(), saved);
}

#[tokio::test]
async fn impersonated_policy_save_does_not_publish_even_with_reviewed_token() {
    let (ctx, root, viewer, id) = setup().await;
    let repo = ResourceAccessRepo::new(ctx.0.clone());
    let mut policy = repo
        .get_policy(ResourceKind::Connection, &id)
        .await
        .unwrap();
    policy
        .rules
        .push(rule("admin", &viewer.id, &["discover", "manage_access"]));
    let saved = repo
        .put_policy(&policy, policy.revision, &actor(&auth(&root)))
        .await
        .unwrap();
    let path = format!("/access/connection/{id}");
    let (status, report) = request(
        &ctx,
        &viewer,
        "POST",
        &format!("{path}/preview"),
        json!({"policy":saved}),
    )
    .await;
    assert_eq!(status, 200, "{report}");
    let mut identity = auth(&viewer);
    identity.real_user = root;
    let (status, error) = request_as(
        &ctx,
        identity,
        "PUT",
        &path,
        json!({"policy":saved,"preview_token":report["token"]}),
    )
    .await;
    assert_eq!(status, 403, "{error}");
    assert_eq!(repo.get_policy(policy.kind, &id).await.unwrap(), saved);
}

#[tokio::test]
async fn effective_membership_covers_every_workspace_origin() {
    let (ctx, root, viewer, id) = setup().await;
    let spaces = otto_state::WorkspacesRepo::new(ctx.0.clone());
    let direct = spaces
        .create("Shared fixture", "/tmp/member", &root.id)
        .await
        .unwrap();
    let home = spaces
        .create("Server home", "/tmp/home", &root.id)
        .await
        .unwrap();
    let scratch = spaces.ensure_scratch("/tmp/scratch").await.unwrap();
    spaces
        .set_member(
            &direct.id,
            &viewer.id,
            otto_core::domain::WorkspaceRole::Viewer,
        )
        .await
        .unwrap();
    let repo = ResourceAccessRepo::new(ctx.0.clone());
    let policy = repo
        .get_policy(ResourceKind::Connection, &id)
        .await
        .unwrap();
    for (ws, user, expected) in [
        (&home.id, &root, "Administrator through root access"),
        (&home.id, &viewer, "No workspace membership"),
        (
            &scratch.id,
            &viewer,
            "Editor through the shared Scratch workspace",
        ),
        (&direct.id, &viewer, "Direct workspace member · viewer"),
    ] {
        sqlx::query("UPDATE connections SET workspace_id=? WHERE id=?")
            .bind(ws)
            .bind(&id)
            .execute(&ctx.0)
            .await
            .unwrap();
        let path = format!("/access/connection/{id}/effective?user_id={}", user.id);
        let (status, body) = request(&ctx, &root, "GET", &path, Value::Null).await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["membership"], expected);
        assert_eq!(
            analysis::membership(&ctx.0, user, &policy, true)
                .await
                .unwrap()
                .as_deref(),
            Some(expected)
        );
    }
    let server = otto_state::McpServersRepo::new(ctx.0.clone())
        .create(otto_state::NewMcpServer {
            workspace_id: home.id,
            name: "example".into(),
            command: "mock".into(),
            args: vec![],
            env: Default::default(),
            enabled: true,
            created_by: root.id.clone(),
        })
        .await
        .unwrap();
    otto_state::McpRegistryRepo::new(ctx.0.clone())
        .set_scope(&server.id, false, &[direct.id])
        .await
        .unwrap();
    let path = format!(
        "/access/mcp_server/{}/effective?user_id={}",
        server.id, viewer.id
    );
    let (status, body) = request(&ctx, &root, "GET", &path, Value::Null).await;
    assert_eq!(status, 200, "{body}");
    assert!(body["membership"]
        .as_str()
        .unwrap()
        .contains("Shared fixture"));
    assert!(matches!(
        request(&ctx, &viewer, "GET", &path, Value::Null).await.0,
        403 | 404
    ));
    assert_eq!(repo.get_policy(policy.kind, &id).await.unwrap(), policy);
}

/// Run both HTTP routers over one SQLite connection. The fake store fails
/// before any driver can connect and counts reads, including failed attempts.
#[tokio::test]
async fn locked_store_blocks_policy_and_runtime_query_but_denied_actor_never_reads_it() {
    use otto_core::auth::{AuthUser, RoleChecker};
    use otto_dbviewer::{DbViewerCtx, DbViewerService};
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    struct Locked(AtomicUsize);
    impl otto_core::secrets::SecretStore for Locked {
        fn get(&self, key: &str) -> Result<Option<String>> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err(Error::Internal(format!(
                "keychain get '{key}': User interaction is not allowed (-25308)"
            )))
        }
        fn put(&self, _: &str, _: &str) -> Result<()> {
            panic!("unexpected credential write")
        }
        fn delete(&self, _: &str) -> Result<()> {
            panic!("unexpected credential deletion")
        }
    }
    #[derive(Clone)]
    struct Fixture {
        base: TestAccess,
        db: Arc<DbViewerService>,
        roles: Arc<dyn RoleChecker>,
    }
    impl AccessCtx for Fixture {
        fn access_pool(&self) -> DbPool {
            self.base.0.clone()
        }
        fn access_db(&self) -> Option<Arc<DbViewerService>> {
            Some(self.db.clone())
        }
    }
    impl DbViewerCtx for Fixture {
        fn db(&self) -> &Arc<DbViewerService> {
            &self.db
        }
        fn roles(&self) -> &Arc<dyn RoleChecker> {
            &self.roles
        }
        fn pool(&self) -> Option<DbPool> {
            Some(self.access_pool())
        }
    }

    let (base, root, viewer, id) = setup().await;
    let pool = base.0.clone();
    let operator = UsersRepo::new(pool.clone())
        .create("operator", "hash", "Operator", false)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO user_feature_grants(user_id,feature,capability) VALUES (?,'database','view')",
    )
    .bind(&operator.id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE connections SET secret_ref='private-fixture-reference' WHERE id=?")
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();
    let repo = ResourceAccessRepo::new(pool.clone());
    let mut policy = repo
        .get_policy(ResourceKind::Connection, &id)
        .await
        .unwrap();
    policy.mode = AccessMode::Enforced;
    policy.rules = vec![
        rule("use", &operator.id, &["discover", "db_query"]),
        rule("see", &viewer.id, &["discover"]),
    ];
    let saved = repo
        .put_policy(&policy, policy.revision, &actor(&auth(&root)))
        .await
        .unwrap();
    let connection = ConnectionsRepo::new(pool.clone());
    let original = serde_json::to_value(connection.get(&id).await.unwrap()).unwrap();
    let locked = Arc::new(Locked(AtomicUsize::new(0)));
    let ctx = Fixture {
        base,
        db: Arc::new(DbViewerService::new(
            connection.clone(),
            locked.clone(),
            otto_state::DbExplorerRepo::new(pool.clone()),
        )),
        roles: Arc::new(otto_rbac::RbacRoleChecker::new(pool)),
    };
    let mut proposed = saved.clone();
    proposed.rules[0].operations.push("db_browse".into());
    let path = format!("/access/connection/{id}");
    let preview = format!("{path}/preview");
    let query = format!("/connections/{id}/db/query");
    let db = otto_dbviewer::api_router(Arc::new(ctx.clone()));
    let query_as = |user: &User| {
        request_json(
            db.clone().layer(axum::Extension(AuthUser(user.clone()))),
            "POST",
            &query,
            json!({"statement":"SELECT 1"}),
        )
    };
    let before = total_changes(&ctx.base).await;
    let (status, report) = request(&ctx, &root, "POST", &preview, json!({"policy":proposed})).await;
    assert_eq!(status, 200, "{report}");
    assert!(
        report["issues"][0]
            .as_str()
            .unwrap()
            .contains("Unlock Keychain"),
        "{report}"
    );
    assert!(!report.to_string().contains("private-fixture-reference"));
    let edit = json!({"policy":proposed,"preview_token":report["token"]});
    let (status, failure) = request(&ctx, &root, "PUT", &path, edit.clone()).await;
    assert_eq!(status, 400, "{failure}");
    assert!(failure["message"]
        .as_str()
        .unwrap()
        .contains("Unlock Keychain"));
    assert!(!failure.to_string().contains("private-fixture-reference"));
    let (status, failure) = query_as(&operator).await;
    assert_eq!(status, 502, "{failure}");
    assert_eq!(failure["code"], "credential_store_locked");
    assert!(failure["message"]
        .as_str()
        .unwrap()
        .contains("Unlock Keychain"));
    assert!(!failure.to_string().contains("private-fixture-reference"));
    assert!(!failure.to_string().contains("-25308"));
    let reads = locked.0.load(Ordering::SeqCst);
    assert_eq!(reads, 3);
    assert_eq!(total_changes(&ctx.base).await, before);

    for (method, url) in [("POST", &preview), ("PUT", &path)] {
        let (status, failure) = request(&ctx, &viewer, method, url, edit.clone()).await;
        assert!(matches!(status, 403 | 404), "{failure}");
        assert!(!failure.to_string().contains("Keychain"));
        assert!(!failure.to_string().contains("private-fixture-reference"));
    }
    let (status, failure) = query_as(&viewer).await;
    assert_eq!(status, 403, "{failure}");
    assert_eq!(failure["code"], "forbidden");
    assert!(
        failure["message"]
            .as_str()
            .unwrap()
            .contains("no_matching_allow"),
        "{failure}"
    );
    assert!(!failure.to_string().contains("Keychain"));
    assert!(!failure.to_string().contains("private-fixture-reference"));
    assert_eq!(locked.0.load(Ordering::SeqCst), reads);
    assert_eq!(total_changes(&ctx.base).await, before);
    assert_eq!(
        repo.get_policy(ResourceKind::Connection, &id)
            .await
            .unwrap(),
        saved
    );
    assert_eq!(
        serde_json::to_value(connection.get(&id).await.unwrap()).unwrap(),
        original
    );
}

/// The warnings in the inventory must agree with the live review routes.
/// Use a visible request so a missing membership cannot mask the freeze.
#[tokio::test]
async fn missing_approver_and_change_freeze_block_the_reported_actions_without_writes() {
    use otto_state::database_changes::{ChangeInput, ChangeTarget, DatabaseChangesRepo};
    let (ctx, root, viewer, id) = setup().await;
    let tmp = tempfile::tempdir().unwrap();
    let server = crate::routes::browser::tests::test_ctx(&ctx.0, tmp.path().to_path_buf()).await;
    let repo = ResourceAccessRepo::new(ctx.0.clone());
    let mut policy = repo
        .get_policy(ResourceKind::Connection, &id)
        .await
        .unwrap();
    policy.mode = AccessMode::Enforced;
    let mut deny = rule("hold", &viewer.id, &["change_execute"]);
    deny.effect = RuleEffect::Deny;
    deny.children = Some(vec!["orders".into()]);
    deny.metadata = Some(otto_core::access::RuleMetadata {
        change_freeze: true,
        ..Default::default()
    });
    policy.rules = vec![
        rule(
            "operator",
            &viewer.id,
            &["discover", "change_submit", "change_execute"],
        ),
        deny,
    ];
    let saved = repo
        .put_policy(&policy, policy.revision, &actor(&auth(&root)))
        .await
        .unwrap();
    let changes = DatabaseChangesRepo::new(ctx.0.clone());
    let change = changes
        .create(
            &ChangeInput {
                title: "Review fixture".into(),
                description: String::new(),
                script: "SELECT 1".into(),
                targets: vec![ChangeTarget {
                    connection_id: id.clone(),
                    node: "db:orders".into(),
                }],
            },
            &root.id,
            &root.id,
        )
        .await
        .unwrap();
    sqlx::query("UPDATE database_changes SET status='awaiting_review', executor_id=? WHERE id=?")
        .bind(&viewer.id)
        .bind(&change.id)
        .execute(&ctx.0)
        .await
        .unwrap();
    let app = crate::routes::database_changes::api_router()
        .layer(axum::Extension(auth(&viewer)))
        .layer(axum::Extension(crate::auth::BearerToken(
            "fixture-only".into(),
        )))
        .with_state(server);
    let before = total_changes(&ctx).await;
    let (status, report) = request(&ctx, &root, "GET", "/access/groups/review", Value::Null).await;
    assert_eq!(status, 200, "{report}");
    assert_eq!(report["pending"][0]["eligible"], false);
    assert_eq!(report["pending"][0]["resources"][0]["freeze"], true);
    let (status, body) = request_json(
        app.clone(),
        "POST",
        &format!("/database-changes/{}/approve", change.id),
        json!({"revision":change.revision}),
    )
    .await;
    assert_eq!(status, 403, "{body}");
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .contains("no_matching_allow"),
        "{body}"
    );
    assert_eq!(total_changes(&ctx).await, before);
    // A previously approved revision is still subject to the current freeze.
    sqlx::query("UPDATE database_changes SET status='approved' WHERE id=?")
        .bind(&change.id)
        .execute(&ctx.0)
        .await
        .unwrap();
    let before = total_changes(&ctx).await;
    let (status, body) = request_json(
        app,
        "POST",
        &format!("/database-changes/{}/execute", change.id),
        json!({"revision":change.revision}),
    )
    .await;
    assert_eq!(status, 403, "{body}");
    assert!(
        body["message"].as_str().unwrap().contains("explicit_deny"),
        "{body}"
    );
    assert_eq!(total_changes(&ctx).await, before);
    assert_eq!(changes.get(&change.id).await.unwrap().status, "approved");
    assert_eq!(
        repo.get_policy(ResourceKind::Connection, &id)
            .await
            .unwrap(),
        saved
    );
}
