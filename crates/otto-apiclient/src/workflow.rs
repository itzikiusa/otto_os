//! Workflow adapter for the existing API-client execution path.
use crate::engine::{self, ApiClientCtx};
use http::{HeaderMap, HeaderValue};
use otto_core::api::ExecuteApiReq;
use otto_core::domain::ApiRequest;
use otto_core::domain::{User, Workspace};
use otto_core::Error::Invalid;
use otto_core::Result;
use serde_json::{json, Value};

fn saved_request(saved: &ApiRequest, params: &Value) -> Result<ExecuteApiReq> {
    let extras = saved.extras.as_ref().unwrap_or(&Value::Null);
    if engine::is_agent_authored(saved) {
        return Err(Invalid(
            "API Run requires a human-reviewed saved request.".into(),
        ));
    }
    if extras.get("transport").is_some_and(|v| v != "http")
        || ["/scripts/pre", "/scripts/post"].iter().any(|path| {
            extras
                .pointer(path)
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty())
        })
    {
        return Err(Invalid(
            "API Run supports HTTP requests without request scripts.".into(),
        ));
    }
    // The advertised method is the user's authorization boundary. A GET
    // recording must never turn into a write after editing the saved request.
    if !saved.method.eq_ignore_ascii_case(
        params
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or("GET"),
    ) || params
        .get("request_updated_at")
        .is_some_and(|v| v != &json!(saved.updated_at))
        || params
            .get("url")
            .is_some_and(|v| v.as_str() != Some(&saved.url))
    {
        return Err(Invalid(
            "The saved API request changed. Review and select it again.".into(),
        ));
    }
    let mut req = engine::request_to_execute(saved);
    engine::apply_extras_settings(extras, &mut req);
    req.environment_id = params
        .get("environment_id")
        .and_then(Value::as_str)
        .map(str::to_owned);
    if req.body_mode == "graphql" {
        let vars = engine::parse_graphql_variables(extras).map_err(Invalid)?;
        req.body = json!({"query":req.body,"variables":vars}).to_string();
    }
    Ok(req)
}

/// Preserve workflow's original object headers and JSON body while accepting
/// the API client's row headers and explicit body modes/settings as well.
fn request(params: &Value) -> Result<ExecuteApiReq> {
    let mut normalized = params
        .as_object()
        .cloned()
        .ok_or_else(|| otto_core::Error::Invalid("api_run: parameters must be an object".into()))?;
    normalized.entry("method").or_insert(json!("GET"));
    if let Some(Value::Object(headers)) = normalized.get("headers") {
        let rows: Vec<Value> = headers
            .iter()
            .filter_map(|(key, value)| value.as_str().map(|value| json!({"key":key,"value":value})))
            .collect();
        normalized.insert("headers".into(), json!(rows));
    }
    let body = normalized.remove("body").unwrap_or(Value::Null);
    let explicit_mode = normalized.contains_key("body_mode");
    let encoded = match body {
        Value::Null => String::new(),
        Value::String(text) if explicit_mode => text,
        value => value.to_string(),
    };
    normalized
        .entry("body_mode")
        .or_insert_with(|| json!(if encoded.is_empty() { "none" } else { "json" }));
    normalized.insert("body".into(), json!(encoded));
    serde_json::from_value(Value::Object(normalized))
        .map_err(|e| otto_core::Error::Invalid(format!("api_run: {e}")))
}

pub async fn execute(
    ctx: &dyn ApiClientCtx,
    ws: &Workspace,
    user: &User,
    params: &Value,
    map_path: impl FnOnce(&str, &Value) -> Result<String>,
) -> Result<(Value, Vec<String>)> {
    let mut req = if let Some(id) = params.get("request_id") {
        let id = id
            .as_str()
            .ok_or_else(|| Invalid("Choose a saved API request.".into()))?;
        ApiClientCtx::require_editor(ctx, user, &ws.id).await?;
        let repo = ApiClientCtx::repo_for(ctx, &user.id).await?;
        let saved = engine::load_step_request(&repo, &ws.id, id)
            .await
            .map_err(Invalid)?;
        if saved.workspace_id != ws.id {
            return Err(Invalid("Choose a request from this workspace.".into()));
        }
        saved_request(&saved, params)?
    } else {
        request(params)?
    };
    if !matches!(
        req.body_mode.as_str(),
        "none" | "raw" | "json" | "form" | "graphql" | "multipart"
    ) {
        return Err(Invalid("Unsupported API Run body mode.".into()));
    }
    if let Some(map) = params.get("path_bindings") {
        req.url = map_path(&req.url, map)?;
    }
    // This is an automated execution on behalf of the run user. Preserve that
    // attribution in history and the existing stored-secret host binding rules.
    const KIND: &str = "workflow";
    let mut headers = HeaderMap::new();
    headers.insert("x-otto-agent", HeaderValue::from_static(KIND));
    let auth = otto_core::auth::AuthContext::automation(user, KIND);
    let response = engine::execute_service(ctx, &ws.id, user, &auth, &headers, req)
        .await
        .map_err(otto_core::Error::from)?;
    let body = if response.truncated || response.too_large {
        Value::String(response.body)
    } else {
        serde_json::from_str(&response.body).unwrap_or(Value::String(response.body))
    };
    let mut logs = vec![format!("api_run: HTTP {}", response.status)];
    if response.truncated || response.too_large {
        logs.push("api_run: response body exceeds the API client's inline size limit; body evidence is inconclusive. Only status and size flags are reliable".into());
    }
    Ok((
        json!({"status":response.status,"body":body,
            "truncated":response.truncated,"too_large":response.too_large}),
        logs,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_and_api_client_request_shapes_keep_their_body_semantics() {
        let legacy = request(
            &json!({"url":"https://example.invalid","headers":{"X-Test":"yes"},"body":"text"}),
        )
        .unwrap();
        assert_eq!(legacy.method, "GET");
        assert_eq!(legacy.headers, json!([{"key":"X-Test","value":"yes"}]));
        assert_eq!(legacy.body, "\"text\"");
        assert_eq!(legacy.body_mode, "json");
        let explicit = request(&json!({"url":"https://example.invalid","body_mode":"raw","body":"text","auth":{"type":"bearer","token":"abc"}})).unwrap();
        assert_eq!(explicit.body, "text");
        assert_eq!(explicit.auth["token"], "abc");
        assert_eq!(
            request(&json!({"url":"https://example.invalid"}))
                .unwrap()
                .body_mode,
            "none"
        );
    }
}

#[cfg(test)]
mod saved_tests {
    use super::*;

    fn fixture(mode: &str, body: &str) -> ApiRequest {
        serde_json::from_value(json!({
            "id":"request","workspace_id":"workspace","name":"Fixture",
            "method":"POST","url":"https://example.invalid/api/{{id}}?q={{id}}",
            "headers":[],"query":[],"body_mode":mode,"body":body,
            "auth":{"type":"none"},"position":0,
            "created_at":"2025-01-02T03:04:05Z","updated_at":"2025-01-02T03:04:05Z",
            "extras":{"settings":{"timeout_ms":4000}}
        }))
        .unwrap()
    }

    #[test]
    fn refuses_changed_method_revision_and_scripts() {
        let mut saved = fixture("raw", "x");
        assert!(saved_request(&saved, &json!({"method":"GET"})).is_err());
        assert!(
            saved_request(&saved, &json!({"method":"POST","request_updated_at":"old"})).is_err()
        );
        saved.extras = Some(json!({"scripts":{"pre":"mutate()"}}));
        assert!(saved_request(&saved, &json!({"method":"POST"})).is_err());
    }

    #[tokio::test]
    async fn wire_bytes_match_saved_body_modes() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let cases = [
            ("raw", "text"),
            ("json", r#""text""#),
            ("json", r#"{"text":42}"#),
        ];
        for (mode, body) in cases {
            let mut saved = fixture(mode, body);
            saved.url = url.clone();
            let req = saved_request(&saved, &json!({"method":"POST"})).unwrap();
            assert_eq!(req.timeout_ms, Some(4000));
            let capture = async {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = Vec::new();
                let start = loop {
                    assert!(sock.read_buf(&mut buf).await.unwrap() > 0);
                    if let Some(pos) = buf.windows(4).position(|s| s == b"\r\n\r\n") {
                        break pos + 4;
                    }
                };
                let headers = String::from_utf8_lossy(&buf[..start]).to_ascii_lowercase();
                let len = headers
                    .lines()
                    .find_map(|s| s.strip_prefix("content-length: "))
                    .unwrap()
                    .parse::<usize>()
                    .unwrap();
                while buf.len() - start < len {
                    assert!(sock.read_buf(&mut buf).await.unwrap() > 0);
                }
                sock.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await
                .unwrap();
                assert_eq!(
                    headers.contains("content-type: application/json"),
                    mode == "json"
                );
                assert_eq!(&buf[start..], body.as_bytes());
            };
            let wid = otto_core::new_id();
            let vars = Default::default();
            let send = engine::build_and_send(&wid, &req, &vars, None, true);
            let (_, result) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
                tokio::join!(capture, send)
            })
            .await
            .unwrap();
            result.unwrap();
        }
    }
}
