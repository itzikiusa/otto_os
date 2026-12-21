use super::*;
use crate::http::tests::lease_fixture;
use axum::body::to_bytes;
use axum::http::StatusCode;
use otto_core::auth::{BoxFuture, RoleChecker};
use otto_core::domain::User;
use otto_core::event::Event;
use std::sync::atomic::{AtomicBool, Ordering};

// Give the other user full workspace admin visibility until access is revoked.
#[derive(Default)]
struct Roles(AtomicBool);

impl RoleChecker for Roles {
    fn check<'a>(
        &'a self,
        _user: &'a User,
        _ws: &'a Id,
        _min_role: WorkspaceRole,
    ) -> BoxFuture<'a, otto_core::Result<()>> {
        Box::pin(async move {
            if self.0.load(Ordering::SeqCst) {
                Err(Error::Forbidden("workspace membership removed".into()))
            } else {
                Ok(())
            }
        })
    }
}

async fn fetch(
    ctx: &Arc<dyn RuntimeCtx>,
    thread: &RuntimeSession,
    user: &User,
    auth: Option<&AuthContext>,
    format: Option<&str>,
) -> Response {
    let state = State(ctx.clone());
    let actor = Extension(AuthUser(user.clone()));
    let auth = auth.cloned().map(Extension);
    let path = Path(thread.id.clone());
    match format {
        Some(format) => {
            export_history(
                state,
                actor,
                auth,
                path,
                Query(ExportQuery {
                    format: Some(format.into()),
                }),
            )
            .await
        }
        None => secret_lease_history(state, actor, auth, path).await,
    }
    .into_response()
}

async fn content(response: Response) -> String {
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

async fn answer(ctx: &Arc<dyn RuntimeCtx>, thread: &RuntimeSession, value: Option<&str>) -> Value {
    let (events, mut cards) = tokio::sync::broadcast::channel(4);
    let args = json!({
        "prompt":"private-prompt", "name":"private-name", "purpose":"private-purpose"
    });
    let answer = async {
        let Event::SecretRequestUpdated {
            request_id,
            pending: true,
            ..
        } = cards.recv().await.unwrap()
        else {
            panic!("expected a pending card")
        };
        crate::answer_secret_request(
            &request_id,
            &thread.created_by,
            &thread.created_by,
            value.map(str::to_owned),
        )
        .unwrap();
    };
    let ask = ctx
        .agent_runtime()
        .request_secret(&events, &args, Some(&thread.id));
    let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(ask, answer)
    })
    .await
    .expect("the private card should settle");
    result.unwrap()
}

#[tokio::test]
async fn lease_exports_are_owner_only_and_follow_current_membership() {
    let roles = Arc::new(Roles::default());
    let (_dir, ctx, thread, owner, admin) = lease_fixture(roles.clone()).await;
    let human = AuthContext::automation(&owner, "test");
    let received = answer(&ctx, &thread, Some("synthetic-answer")).await;
    let handle = received["handle"].as_str().unwrap();
    assert!(ctx
        .agent_runtime()
        .redeem_secret_lease(&thread.id, handle, "private-purpose")
        .is_ok());
    assert_eq!(answer(&ctx, &thread, None).await["status"], "declined");
    let expected = json!([
        {"handle":handle, "outcome":"redeemed_and_expired"},
        {"handle":null, "outcome":"declined"}
    ]);
    for format in [None, Some("json"), Some("markdown")] {
        let body = content(fetch(&ctx, &thread, &owner, Some(&human), format).await).await;
        for text in [
            "private-prompt",
            "private-name",
            "private-purpose",
            "synthetic-answer",
        ] {
            assert!(!body.contains(text));
        }
        if format == Some("markdown") {
            assert!(!body.contains(handle));
        } else {
            let payload: Value = serde_json::from_str(&body).unwrap();
            let rows = if format.is_some() {
                &payload["secret_leases"]
            } else {
                &payload
            };
            assert_eq!(rows, &expected);
        }
    }

    let mut root = admin.clone();
    root.is_root = true;
    let mut impersonating = human.clone();
    impersonating.real_user = root.clone();
    let mut agent = human.clone();
    agent.managed_session_id = Some(thread.id.clone());
    let mut mcp = human.clone();
    mcp.mcp_only = true;
    let mut shared = human.clone();
    shared.scope = Some(otto_core::auth::SessionScope {
        session_id: thread.id.clone(),
        role: WorkspaceRole::Viewer,
        otp_pending: false,
    });
    for (user, auth) in [
        (&owner, Some(agent)),
        (&owner, Some(mcp)),
        (&owner, Some(shared)),
        (&owner, Some(impersonating)),
        (&owner, None),
        (&admin, Some(AuthContext::automation(&admin, "test"))),
        (&root, Some(AuthContext::automation(&root, "test"))),
    ] {
        let reply = fetch(&ctx, &thread, user, auth.as_ref(), None).await;
        assert_eq!(reply.status(), StatusCode::FORBIDDEN);
        let export = fetch(&ctx, &thread, user, auth.as_ref(), Some("json")).await;
        let body = content(export).await;
        assert!(!body.contains(handle));
        assert!(!body.contains("synthetic-answer"));
        let payload: Value = serde_json::from_str(&body).unwrap();
        assert!(payload.get("secret_leases").is_none());
    }

    roles.0.store(true, Ordering::SeqCst);
    for format in [None, Some("json"), Some("md")] {
        let reply = fetch(&ctx, &thread, &owner, Some(&human), format).await;
        assert_eq!(reply.status(), StatusCode::FORBIDDEN);
    }
}

#[tokio::test]
async fn projection_rejects_mismatched_and_malformed_rows() {
    let (_dir, _ctx, thread, _, _) = lease_fixture(Arc::new(Roles::default())).await;
    let id = otto_core::new_id();
    let handle = format!("otto-secret://{id}");
    let row = json!({
        "lease_id": id, "session_id":thread.id, "owner":thread.created_by,
        "workspace_id":thread.workspace_id, "handle":handle,
        "outcome":"expired", "purpose":"private-field", "extra":"private-field"
    });
    assert_eq!(
        project_lease(&thread, &row),
        Some(json!({"handle":handle,"outcome":"expired"}))
    );
    for key in [
        "lease_id",
        "session_id",
        "owner",
        "workspace_id",
        "handle",
        "outcome",
    ] {
        for bad in [json!("foreign"), json!(null), json!(false)] {
            let mut invalid = row.clone();
            invalid[key] = bad;
            assert!(project_lease(&thread, &invalid).is_none(), "{key}");
        }
    }
    let mut spoofed = row.clone();
    spoofed["lease_id"] = json!("untrusted metadata");
    spoofed["handle"] = json!("otto-secret://untrusted metadata");
    assert!(project_lease(&thread, &spoofed).is_none());
}
