//! The outward "Otto as an MCP server" — **Streamable HTTP transport** glue.
//!
//! The JSON-RPC framing (`initialize` / `tools/list` / `tools/call`, batches,
//! notifications → 202) lives in [`otto_mcp::outward::jsonrpc`]; this module
//! mounts it and implements its narrow [`OutwardTools`] trait over
//! [`ServerCtx`]: `tools/list` is [`mcp_tools_list`] (per-token scope) and every
//! `tools/call` funnels through [`governed_invoke`], the same governed choke
//! point the stdio bridge uses, so enable/approval/audit are identical on both
//! paths.

use async_trait::async_trait;
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::response::Response;
use otto_core::auth::AuthContext;
use otto_core::Error;
use otto_mcp::outward::{jsonrpc, OutwardTools};
use serde_json::Value;

use crate::auth::CurrentAuthContext;
use crate::mcp_outward::{governed_invoke, rest::REST, settings::mcp_tools_list};
use crate::state::ServerCtx;

/// [`OutwardTools`] over the server context.
struct ServerTools<'a>(&'a ServerCtx);

#[async_trait]
impl OutwardTools for ServerTools<'_> {
    async fn list(&self, auth: &AuthContext) -> Vec<Value> {
        mcp_tools_list(&self.0.pool, auth.mcp_scope.as_ref()).await
    }

    async fn call(&self, auth: &AuthContext, tool: &str, args: &Value) -> Result<Value, Error> {
        governed_invoke(self.0, auth, tool, args, false, None, false)
            .await
            .map_err(|e| e.0)
    }
}

/// `GET /api/v1/mcp/http` — 405: no standalone SSE stream (see
/// [`jsonrpc::get_response`]).
pub async fn mcp_http_get() -> Response {
    jsonrpc::get_response()
}

// The JSON-RPC dispatcher ignores notifications. They cannot renew a stale
// session as a fresh connection, even in a batch.
fn initializes_connection(body: &Value) -> bool {
    let request =
        |message: &Value| message.get("id").is_some() && message["method"] == "initialize";
    match body.as_array() {
        Some(batch) => batch.iter().any(request),
        None => request(body),
    }
}

/// `POST /api/v1/mcp/http` — one JSON-RPC message or a batch. The caller is
/// already authenticated (`auth_middleware`) and confined (`feature_guard`).
pub async fn mcp_http_post(
    State(ctx): State<ServerCtx>,
    CurrentAuthContext(auth): CurrentAuthContext,
    headers: HeaderMap,
    untimed: Option<axum::Extension<crate::telemetry::UntimedMark>>,
    Query(q): Query<std::collections::HashMap<String, String>>,
    raw: axum::body::Bytes,
) -> Response {
    // Parsed here, not by the `Json` extractor: its plain-text 400 is not a
    // JSON-RPC answer, so a client sending a malformed body got no -32700.
    let body: Value = match serde_json::from_slice(&raw) {
        Ok(v) => v,
        Err(e) => return jsonrpc::parse_error_response(&e.to_string()),
    };
    // A `tools/call` of `wait_session` parks like the LONG_POLLS route it
    // self-calls: keep it out of the operation timings (S9-304).
    if let Some(axum::Extension(mark)) = &untimed {
        if crate::telemetry::jsonrpc_calls_long_poll(&body) {
            mark.mark();
        }
    }
    let register = || {
        ctx.mcp
            .register_http_client(&headers, &auth, &body, initializes_connection(&body))
    };
    let resp = if q.get("mode").is_some_and(|m| m == "code") {
        if body.as_array().is_some_and(|batch| batch.len() > 16) {
            return axum::response::IntoResponse::into_response(axum::Json(serde_json::json!({
                "jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":"Maximum 16 Code Mode messages per batch"}
            })));
        }
        let profile = q.get("profile").map(String::as_str);
        if let Err(e) = otto_mcp::profiles::resolve_param_strict(&ctx.pool, profile).await {
            return axum::response::IntoResponse::into_response(crate::error::ApiError(e));
        }
        let client_identity = register().await;
        jsonrpc::post_response_tracked(
            &CodeTools { ctx: &ctx, profile },
            &auth,
            &body,
            &ctx.version,
            Some(ctx.mcp.client_verifier()),
            Some(&client_identity),
        )
        .await
    } else {
        // `?profile=<id>[,<id>]`: this connection's MCP profile narrows tools/list
        // and refuses calls outside it; absent ⇒ every enabled tool, as before.
        let filter = match otto_mcp::profiles::resolve_param(
            &ctx.pool,
            q.get("profile").map(String::as_str),
        )
        .await
        {
            Ok(f) => f,
            Err(e) => {
                return axum::response::IntoResponse::into_response(crate::error::ApiError(e))
            }
        };
        let tools = otto_mcp::profiles::ProfiledTools {
            inner: &ServerTools(&ctx),
            filter,
        };
        let client_identity = register().await;
        jsonrpc::post_response_tracked(
            &tools,
            &auth,
            &body,
            &ctx.version,
            Some(ctx.mcp.client_verifier()),
            Some(&client_identity),
        )
        .await
    };
    let _ = ctx.mcp.persist_client_verifications().await;
    resp
}

struct CodeTools<'a> {
    ctx: &'a ServerCtx,
    profile: Option<&'a str>,
}

struct Caller<'a> {
    tools: &'a CodeTools<'a>,
    auth: &'a AuthContext,
}

#[async_trait]
impl OutwardTools for CodeTools<'_> {
    async fn list(&self, _: &AuthContext) -> Vec<Value> {
        otto_mcp::code_mode::specs()
    }
    async fn call(&self, auth: &AuthContext, name: &str, args: &Value) -> Result<Value, Error> {
        Ok(otto_mcp::code_mode::run(&Caller { tools: self, auth }, name, args).await)
    }
}

impl otto_mcp::code_mode::Host for Caller<'_> {
    async fn catalog(&self) -> Result<Vec<Value>, String> {
        let ctx = self.tools.ctx;
        let mut specs = mcp_tools_list(&ctx.pool, self.auth.mcp_scope.as_ref()).await;
        specs.extend(
            REST.visible(&ctx.pool, self.auth)
                .await
                .into_iter()
                .filter_map(|bare| REST.spec(&bare)),
        );
        if let Some(filter) =
            otto_mcp::profiles::resolve_param_strict(&ctx.pool, self.tools.profile)
                .await
                .map_err(|e| e.to_string())?
        {
            filter.retain_listed(&mut specs);
        }
        Ok(specs)
    }
    async fn tool_names(&self) -> Result<std::collections::HashSet<String>, String> {
        let ctx = self.tools.ctx;
        let mut names: std::collections::HashSet<String> =
            mcp_tools_list(&ctx.pool, self.auth.mcp_scope.as_ref())
                .await
                .into_iter()
                .filter_map(|v| v["name"].as_str().map(String::from))
                .collect();
        names.extend(REST.visible_tool_names(&ctx.pool, self.auth).await);
        if let Some(f) = otto_mcp::profiles::resolve_param_strict(&ctx.pool, self.tools.profile)
            .await
            .map_err(|e| e.to_string())?
        {
            names.retain(|n| f.allows(n));
        }
        Ok(names)
    }
    async fn invoke(&self, name: &str, args: Value) -> Result<Value, Value> {
        use serde_json::json;
        let ctx = self.tools.ctx;
        if let Some(filter) =
            otto_mcp::profiles::resolve_param_strict(&ctx.pool, self.tools.profile)
                .await
                .map_err(|e| json!({"error":e.to_string()}))?
        {
            if !filter.allows(name) {
                return Err(json!({"decision":"denied","reason":filter.denial(name)}));
            }
        }
        let env = governed_invoke(ctx, self.auth, name, &args, false, None, true)
            .await
            .map_err(|e| json!({"error":e.0.to_string()}))?;
        otto_mcp::code_mode::unpack(env)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_initialize_requests_renew_the_connection_revision() {
        let init = json!({"id": 1, "method": "initialize"});
        let list = json!({"id": 2, "method": "tools/list"});
        let notify = json!({"method": "initialize"});
        assert!(initializes_connection(&init));
        assert!(initializes_connection(&json!([list, init])));
        assert!(!initializes_connection(&json!([notify, list])));
        assert!(!initializes_connection(&list));
    }
}
