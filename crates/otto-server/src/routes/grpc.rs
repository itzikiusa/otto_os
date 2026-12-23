//! gRPC / protobuf endpoints for the API client — thin handlers over
//! `otto_apiclient::grpc_call` (variables, secrets, route) and the
//! `otto_apiclient::grpc` engine (parsing, reflection, channels, invocation):
//!   POST /workspaces/{wid}/api-client/grpc/describe  — parse a `.proto`, list
//!        services/methods + a JSON request skeleton (viewable descriptors).
//!   POST /workspaces/{wid}/api-client/grpc/invoke    — dynamically invoke a
//!        unary method (JSON in → JSON out) through a real gRPC connection.
//!   POST /workspaces/{wid}/api-client/grpc/reflect   — list services/methods
//!        via the server's reflection API (no .proto upload).

use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::Json;

use otto_apiclient::grpc::{self as engine, GrpcDescribeReq, GrpcDescribeResp};
use otto_apiclient::grpc_call::{self, WorkspaceGrpcInvoke, WorkspaceGrpcReflect};
use otto_core::api::ApiResponse;
use otto_core::domain::WorkspaceRole;
use otto_core::Id;

use crate::auth::{require_ws_role, CurrentAuthContext, CurrentUser};
use crate::error::ApiResult;
use crate::state::ServerCtx;

pub async fn describe(
    Path(wid): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Json(req): Json<GrpcDescribeReq>,
) -> ApiResult<Json<GrpcDescribeResp>> {
    require_ws_role(&ctx, &user, &wid, WorkspaceRole::Editor).await?;
    Ok(Json(engine::describe(&req).await?))
}

pub async fn invoke(
    Path(wid): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    CurrentAuthContext(auth): CurrentAuthContext,
    headers: HeaderMap,
    Json(req): Json<WorkspaceGrpcInvoke>,
) -> ApiResult<Json<ApiResponse>> {
    require_ws_role(&ctx, &user, &wid, WorkspaceRole::Editor).await?;
    Ok(Json(
        grpc_call::invoke(&ctx, &wid, &auth, &headers, req).await?,
    ))
}

/// `POST /workspaces/{wid}/api-client/grpc/reflect` — list services/methods via
/// the server's reflection API (no .proto upload).
pub async fn reflect(
    Path(wid): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    CurrentAuthContext(auth): CurrentAuthContext,
    headers: HeaderMap,
    Json(req): Json<WorkspaceGrpcReflect>,
) -> ApiResult<Json<GrpcDescribeResp>> {
    require_ws_role(&ctx, &user, &wid, WorkspaceRole::Editor).await?;
    Ok(Json(
        grpc_call::reflect(&ctx, &wid, &auth, &headers, req).await?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use otto_apiclient::grpc;
    use otto_apiclient::grpc_call::{resolve_request, substitute_message, GrpcOptions};
    use serde_json::json;

    #[test]
    fn message_variables_preserve_json_escaping_and_nested_types() {
        let vars = json!({"tenant":"a\"b\n\\&"}).as_object().unwrap().clone();
        let body = substitute_message(
            r#"{"tenant":"{{tenant}}","nested":["{{tenant}}",true,3]}"#,
            &vars,
        )
        .unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&body).unwrap(),
            json!({"tenant":"a\"b\n\\&","nested":["a\"b\n\\&",true,3]})
        );
        assert!(substitute_message("{broken", &vars).is_err());
        assert_eq!(substitute_message("", &vars).unwrap(), "{}");
    }

    #[test]
    fn wrapper_accepts_legacy_requests_and_workspace_resolution_options() {
        let old: WorkspaceGrpcInvoke =
            serde_json::from_value(json!({"url":"https://example.test","method":"/Test/Read"}))
                .unwrap();
        assert!(old.options.environment_id.is_none());
        let new: WorkspaceGrpcReflect = serde_json::from_value(json!({"url":"{{host}}","headers":[{"key":"authorization","value":"{{token}}"}],"environment_id":"env","vars":{"host":"https://example.test"},"confirm_new_host":true})).unwrap();
        assert_eq!(new.options.environment_id.as_deref(), Some("env"));
        assert!(new.options.confirm_new_host);
        assert_eq!(new.request.headers[0].value, "{{token}}");
    }
    #[tokio::test]
    async fn grpc_resolves_workspace_environment_and_enforces_secret_host_binding() {
        use crate::routes::browser::tests::{mem_pool, root_user, seed_workspace, test_ctx};
        let pool = mem_pool().await;
        let tmp = tempfile::TempDir::new().unwrap();
        let wid: Id = "grpc-env-test".into();
        seed_workspace(&pool, &wid).await;
        let ctx = test_ctx(&pool, tmp.path().to_path_buf()).await;
        let Json(env) = super::super::api_client::create_environment(Path(wid.clone()), State(ctx.clone()), CurrentUser(root_user()),
            Json(serde_json::from_value(json!({"name":"dev","variables":{"host":"http://127.0.0.1:50051","tenant":"plain"},"secret_keys":["token"],"secret_values":{"token":"stored-token"}})).unwrap())).await.unwrap();
        let options: GrpcOptions =
            serde_json::from_value(json!({"environment_id":env.id,"vars":{"tenant":"override"}}))
                .unwrap();
        let mut url = "{{host}}".to_string();
        let mut headers: Vec<grpc::KV> =
            serde_json::from_value(json!([{"key":"x-tenant","value":"{{tenant}}"}])).unwrap();
        let mut body = r#"{"tenant":"{{tenant}}"}"#.to_string();
        resolve_request(
            &ctx,
            &wid,
            &mut url,
            &mut headers,
            Some(&mut body),
            &options,
            false,
        )
        .await
        .unwrap();
        assert_eq!(url, "http://127.0.0.1:50051");
        assert_eq!(headers[0].value, "override");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&body).unwrap(),
            json!({"tenant":"override"})
        );
        let mut headers: Vec<grpc::KV> =
            serde_json::from_value(json!([{"key":"authorization","value":"Bearer {{token}}"}]))
                .unwrap();
        let error = resolve_request(&ctx, &wid, &mut url, &mut headers, None, &options, false)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("needs_confirm=new_host"));
        let confirmed = GrpcOptions {
            confirm_new_host: true,
            ..options
        };
        // An agent can't confirm; the refusal (the same text as REST, from
        // `find_unbound_secret` with the store) says a person has to send it.
        let refused = resolve_request(&ctx, &wid, &mut url, &mut headers, None, &confirmed, true)
            .await
            .expect_err("an agent can't confirm a new host");
        let text = refused.to_string();
        assert!(text.contains("host '127.0.0.1'"), "{text}");
        assert!(text.contains("a person must send it"), "{text}");
        resolve_request(&ctx, &wid, &mut url, &mut headers, None, &confirmed, false)
            .await
            .unwrap();
        assert_eq!(headers[0].value, "Bearer stored-token");
        let foreign: Id = "grpc-other-workspace".into();
        seed_workspace(&pool, &foreign).await;
        assert!(resolve_request(
            &ctx,
            &foreign,
            &mut url,
            &mut headers,
            None,
            &confirmed,
            false
        )
        .await
        .is_err());
    }
}
