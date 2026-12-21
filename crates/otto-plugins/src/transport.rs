//! Bounded sidecar transport and credential-brokered Jira requests.
//! Caller and capability authorization stay with the server's routes.

use std::collections::HashMap;
use std::time::Duration;

use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::{engine::general_purpose::STANDARD, Engine as _};

/// Both authorized entry points pass only the selected caller identity.
/// Never relay incoming credentials, cookies, or identity headers.
pub(crate) async fn relay(
    client: &reqwest::Client,
    port: u16,
    token: String,
    rest: &str,
    req: Request,
    user: Option<(String, String)>,
) -> Response {
    let method = req.method().clone();
    let query = req
        .uri()
        .query()
        .map(|q| format!("?{q}"))
        .unwrap_or_default();
    let pass = passed_headers(req.headers(), &["content-type", "accept", "if-none-match"]);

    let body = match axum::body::to_bytes(req.into_body(), 16 * 1024 * 1024).await {
        Ok(b) => b,
        Err(_) => return (StatusCode::PAYLOAD_TOO_LARGE, "body too large").into_response(),
    };

    let url = format!("http://127.0.0.1:{port}/{rest}{query}");
    let rmethod =
        reqwest::Method::from_bytes(method.as_str().as_bytes()).unwrap_or(reqwest::Method::GET);
    // `Bytes` → reqwest body without copying the (≤ 16 MB) buffer again.
    let mut rb = client.request(rmethod, &url).body(body);
    rb = rb.header("x-otto-plugin-token", token);
    for (name, value) in pass {
        rb = rb.header(name, value);
    }
    if let Some((id, name)) = user {
        rb = rb
            .header("x-otto-user", id.as_str())
            .header("x-otto-user-name", name);
    }
    forward(rb).await
}

/// Sidecar connect deadline: a plugin on loopback either accepts at once or
/// is not there.
pub(crate) const PROXY_CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
/// Whole-request deadline (send → last body byte). A hung sidecar used to pin
/// one of the webview's 6 sockets forever (perf SI-08); now it answers 504.
pub(crate) const PROXY_TIMEOUT: Duration = Duration::from_secs(60);

/// The proxy's client: loopback-only, bounded connect + total time, never
/// routes through ambient HTTP proxies and NEVER follows redirects (a sidecar
/// returning 302/307 must not trigger SSRF or leak `x-otto-plugin-token` /
/// `x-otto-user` to another host).
pub(crate) fn proxy_client(connect: Duration, total: Duration) -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(connect)
        .timeout(total)
        .build()
        .unwrap_or_default()
}

/// Send a proxied request and relay the sidecar's answer. A deadline hit —
/// while waiting for headers OR mid-body — is `504`, never a truncated `200`.
async fn forward(rb: reqwest::RequestBuilder) -> Response {
    forward_with_limit(rb, 64 * 1024 * 1024).await
}

async fn forward_with_limit(rb: reqwest::RequestBuilder, limit: usize) -> Response {
    let mut resp = match rb.send().await {
        Ok(r) => r,
        Err(e) if e.is_timeout() => {
            return (StatusCode::GATEWAY_TIMEOUT, "plugin did not answer in time").into_response()
        }
        Err(e) => return (StatusCode::BAD_GATEWAY, format!("plugin proxy: {e}")).into_response(),
    };
    let status = resp.status();
    let ct = resp.headers().get(reqwest::header::CONTENT_TYPE).cloned();
    let ct = ct.unwrap_or(HeaderValue::from_static("application/octet-stream"));
    let pass = passed_headers(resp.headers(), &RESPONSE_HEADERS);
    if resp
        .content_length()
        .is_some_and(|size| size > limit as u64)
    {
        return (
            StatusCode::BAD_GATEWAY,
            "plugin response exceeds the buffered response limit",
        )
            .into_response();
    }
    let mut bytes = Vec::new();
    loop {
        match resp.chunk().await {
            Ok(Some(chunk)) => {
                if chunk.len() > limit.saturating_sub(bytes.len()) {
                    return (
                        StatusCode::BAD_GATEWAY,
                        "plugin response exceeds the buffered response limit",
                    )
                        .into_response();
                }
                bytes.extend_from_slice(&chunk);
            }
            Ok(None) => break,
            Err(e) if e.is_timeout() => {
                return (StatusCode::GATEWAY_TIMEOUT, "plugin response timed out").into_response()
            }
            Err(e) => {
                return (StatusCode::BAD_GATEWAY, format!("plugin proxy body: {e}")).into_response()
            }
        }
    }
    let mut out = Response::builder()
        .status(StatusCode::from_u16(status.as_u16()).unwrap_or(StatusCode::BAD_GATEWAY))
        .header("content-type", ct.as_bytes());
    for (name, value) in pass {
        out = out.header(name, value);
    }
    let out = out.body(Body::from(bytes));
    out.unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response())
}

/// Sidecar response headers relayed to the caller (besides content-type);
/// everything else (cookies, CORS, framing…) stays with the sidecar.
const RESPONSE_HEADERS: [&str; 5] = [
    "content-disposition",
    "cache-control",
    "etag",
    "last-modified",
    "content-encoding",
];

/// The allowlisted `names` present in `headers`, as (name, raw value) pairs.
fn passed_headers(headers: &HeaderMap, names: &[&'static str]) -> Vec<(&'static str, Vec<u8>)> {
    let get = |n: &&'static str| Some((*n, headers.get(*n)?.as_bytes().to_vec()));
    names.iter().filter_map(get).collect()
}

/// Split `[/api/v1]/plugins/<slug>/<rest>` — the PREFIX only: a later
/// `/plugins/` inside `<rest>` belongs to the sidecar's own path.
pub fn split_plugin_path(path: &str) -> Option<(String, String)> {
    let after = path.strip_prefix("/api/v1").unwrap_or(path);
    let after = after.strip_prefix("/plugins/")?;
    let mut it = after.splitn(2, '/');
    let slug = it.next()?.to_string();
    let rest = it.next().unwrap_or("").to_string();
    if slug.is_empty() {
        return None;
    }
    Some((slug, rest))
}

/// Validate a brokered Jira REST API path: must stay strictly under `/rest/`,
/// with no traversal, scheme, userinfo, query smuggling, or control bytes.
pub fn validate_brokered_jira_path(path: &str) -> Result<&str, &'static str> {
    if !path.starts_with("/rest/") {
        return Err("Jira proxy path must start with '/rest/'");
    }
    if path.len() > 1024 {
        return Err("Jira proxy path exceeds 1024 bytes");
    }
    if path.contains("..")
        || path.contains("//")
        || path.contains('\\')
        || path.contains('@')
        || path.contains("://")
        || path.contains('?')
        || path.contains('#')
        || path.bytes().any(|b| b < 0x20 || b == 0x7f)
    {
        return Err("Jira proxy path contains disallowed characters or traversal");
    }
    Ok(path)
}

/// Build an SSRF-guarded, redirect-disabled HTTP client for brokered Jira calls
/// (explicit local targets allowed for local fixtures/tests).
async fn jira_proxy_client(url: &str) -> Result<reqwest::Client, String> {
    let parsed = reqwest::Url::parse(url).map_err(|e| format!("invalid Jira url: {e}"))?;
    if otto_netguard::is_explicit_local_target(&parsed) {
        return reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| format!("jira proxy client: {e}"));
    }
    otto_netguard::check_url(url).await?;
    otto_netguard::guarded_client_builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| format!("jira proxy client: {e}"))
}

/// Execute one brokered Jira API request with Otto injecting Basic Auth
/// server-side so no reusable Jira credential ever enters the plugin (OT-24.27).
pub async fn execute_brokered_jira_request(
    base_url: &str,
    email: &str,
    token: &str,
    method: &str,
    path: &str,
    query: &HashMap<String, String>,
    body: Option<&serde_json::Value>,
) -> Result<(u16, String, serde_json::Value), (StatusCode, String)> {
    const MAX_JIRA_PROXY_BYTES: usize = 8 * 1024 * 1024;
    let valid_path = validate_brokered_jira_path(path)
        .map_err(|msg| (StatusCode::BAD_REQUEST, msg.to_string()))?;
    let rmethod = match method {
        "GET" => reqwest::Method::GET,
        "POST" => reqwest::Method::POST,
        "PUT" => reqwest::Method::PUT,
        "DELETE" => reqwest::Method::DELETE,
        _ => {
            return Err((
                StatusCode::BAD_REQUEST,
                "method must be GET, POST, PUT, or DELETE".to_string(),
            ))
        }
    };
    let base = reqwest::Url::parse(base_url.trim_end_matches('/')).map_err(|_| {
        (
            StatusCode::BAD_GATEWAY,
            "invalid Jira account base URL".to_string(),
        )
    })?;
    let target_str = format!("{}{}", base.as_str().trim_end_matches('/'), valid_path);
    let mut target = reqwest::Url::parse(&target_str).map_err(|_| {
        (
            StatusCode::BAD_REQUEST,
            "invalid Jira target URL".to_string(),
        )
    })?;
    // Ensure the assembled URL cannot escape the Jira account's host/origin.
    if target.scheme() != base.scheme()
        || target.host_str() != base.host_str()
        || target.port_or_known_default() != base.port_or_known_default()
    {
        return Err((
            StatusCode::BAD_REQUEST,
            "Jira proxy path escaped account origin".to_string(),
        ));
    }
    if !query.is_empty() {
        let mut pairs = target.query_pairs_mut();
        for (k, v) in query {
            pairs.append_pair(k, v);
        }
    }
    let client = jira_proxy_client(target.as_str()).await.map_err(|e| {
        (
            StatusCode::BAD_GATEWAY,
            otto_core::redact::redact_text(&e).value,
        )
    })?;
    let auth_header = format!("Basic {}", STANDARD.encode(format!("{email}:{token}")));
    let mut rb = client
        .request(rmethod, target)
        .header("authorization", auth_header)
        .header("accept", "application/json");
    if let Some(payload) = body {
        rb = rb.json(payload);
    }
    let mut resp = rb.send().await.map_err(|e| {
        let status = if e.is_timeout() {
            StatusCode::GATEWAY_TIMEOUT
        } else {
            StatusCode::BAD_GATEWAY
        };
        (status, otto_core::redact::redact_text(&e.to_string()).value)
    })?;
    let status = resp.status().as_u16();
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/json")
        .to_string();
    let mut bytes = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| {
        (
            StatusCode::BAD_GATEWAY,
            otto_core::redact::redact_text(&e.to_string()).value,
        )
    })? {
        if bytes.len().saturating_add(chunk.len()) > MAX_JIRA_PROXY_BYTES {
            return Err((
                StatusCode::BAD_GATEWAY,
                "Jira response exceeds 8 MiB broker limit".to_string(),
            ));
        }
        bytes.extend_from_slice(&chunk);
    }
    let parsed_body = serde_json::from_slice::<serde_json::Value>(&bytes).unwrap_or_else(|_| {
        serde_json::Value::String(String::from_utf8_lossy(&bytes).into_owned())
    });
    Ok((status, content_type, parsed_body))
}

#[cfg(test)]
mod proxy_timeout_tests {
    use super::*;

    use std::sync::Mutex;

    /// A sidecar that accepts and then never answers (the SI-08 hang).
    async fn hung_listener() -> (u16, tokio::task::JoinHandle<()>) {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let h = tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((sock, _)) = l.accept().await {
                held.push(sock); // keep it open, say nothing
            }
        });
        (port, h)
    }

    #[tokio::test]
    async fn a_hung_plugin_gets_504_after_the_deadline() {
        let (port, h) = hung_listener().await;
        let client = proxy_client(Duration::from_millis(500), Duration::from_millis(300));
        let started = std::time::Instant::now();
        let resp = forward(client.get(format!("http://127.0.0.1:{port}/x"))).await;
        assert_eq!(resp.status(), StatusCode::GATEWAY_TIMEOUT);
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "bounded by the deadline"
        );
        h.abort();
    }

    #[tokio::test]
    async fn oversized_plugin_responses_are_rejected_before_publication() {
        for chunked in [false, true] {
            for size in [16usize, 17] {
                let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let port = l.local_addr().unwrap().port();
                let peer = tokio::spawn(async move {
                    use tokio::io::{AsyncReadExt, AsyncWriteExt};
                    let (mut socket, _) = l.accept().await.unwrap();
                    let mut request = Vec::new();
                    while !request.ends_with(b"\r\n\r\n") {
                        request.push(socket.read_u8().await.unwrap());
                        assert!(request.len() <= 8192, "fixture request header too large");
                    }
                    let framing = if chunked {
                        "Transfer-Encoding: chunked\r\n".to_string()
                    } else {
                        format!("Content-Length: {size}\r\n")
                    };
                    socket.write_all(format!("HTTP/1.1 201 Created\r\nContent-Type: application/json\r\n{framing}\r\n").as_bytes()).await.unwrap();
                    let body = "x".repeat(size);
                    let wire = if chunked {
                        format!("{size:x}\r\n{body}\r\n0\r\n\r\n")
                    } else {
                        body
                    };
                    let _ = socket.write_all(wire.as_bytes()).await;
                });
                let client = proxy_client(PROXY_CONNECT_TIMEOUT, PROXY_TIMEOUT);
                let response =
                    forward_with_limit(client.get(format!("http://127.0.0.1:{port}/data")), 16)
                        .await;
                assert_eq!(
                    response.status(),
                    if size > 16 {
                        StatusCode::BAD_GATEWAY
                    } else {
                        StatusCode::CREATED
                    },
                    "chunked={chunked}, size={size}"
                );
                if size == 16 {
                    assert_eq!(response.headers()["content-type"], "application/json");
                    assert_eq!(
                        axum::body::to_bytes(response.into_body(), 32)
                            .await
                            .unwrap()
                            .len(),
                        16
                    );
                }
                peer.await.unwrap();
            }
        }
    }

    /// Only the leading `[/api/v1]/plugins/<slug>/` is the route: a later
    /// `/plugins/` belongs to the sidecar's own path.
    #[test]
    fn only_the_route_prefix_is_split_off() {
        let split = |p: &str| split_plugin_path(p);
        let pair = |a: &str, b: &str| Some((a.to_string(), b.to_string()));
        assert_eq!(split("/api/v1/plugins/tp/a/b"), pair("tp", "a/b"));
        assert_eq!(split("/plugins/tp"), pair("tp", ""));
        assert_eq!(
            split("/plugins/tp/x/plugins/other/y"),
            pair("tp", "x/plugins/other/y")
        );
        assert_eq!(split("/api/v1/plugins/"), None);
        assert_eq!(split("/elsewhere/plugins/tp/x"), None);
    }

    /// Caching/download headers pass both ways; everything else stays put.
    #[tokio::test]
    async fn only_allowlisted_headers_are_relayed() {
        let mut inbound = HeaderMap::new();
        inbound.insert("if-none-match", HeaderValue::from_static("\"v1\""));
        inbound.insert("cookie", HeaderValue::from_static("session=x"));
        let pass = passed_headers(&inbound, &["content-type", "accept", "if-none-match"]);
        assert_eq!(pass, vec![("if-none-match", b"\"v1\"".to_vec())]);

        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let h = tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            if let Ok((mut s, _)) = l.accept().await {
                let mut buf = [0u8; 1024];
                let _ = s.read(&mut buf).await;
                let _ = s
                    .write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/csv\r\netag: \"e1\"\r\ncontent-disposition: attachment\r\nset-cookie: a=b\r\ncontent-length: 2\r\n\r\nok")
                    .await;
            }
        });
        let client = proxy_client(PROXY_CONNECT_TIMEOUT, PROXY_TIMEOUT);
        let resp = forward(client.get(format!("http://127.0.0.1:{port}/x"))).await;
        assert_eq!(resp.headers()["content-type"], "text/csv");
        assert_eq!(resp.headers()["etag"], "\"e1\"");
        assert_eq!(resp.headers()["content-disposition"], "attachment");
        assert!(resp.headers().get("set-cookie").is_none());
        h.abort();
    }

    #[tokio::test]
    async fn a_live_plugin_is_relayed() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let h = tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            if let Ok((mut s, _)) = l.accept().await {
                let mut buf = [0u8; 1024];
                let _ = s.read(&mut buf).await;
                let _ = s
                    .write_all(b"HTTP/1.1 201 Created\r\ncontent-type: text/plain\r\ncontent-length: 2\r\n\r\nok")
                    .await;
            }
        });
        let client = proxy_client(PROXY_CONNECT_TIMEOUT, PROXY_TIMEOUT);
        let resp = forward(client.get(format!("http://127.0.0.1:{port}/x"))).await;
        assert_eq!(resp.status(), StatusCode::CREATED);
        let body = axum::body::to_bytes(resp.into_body(), 1024).await.unwrap();
        assert_eq!(&body[..], b"ok");
        h.abort();
    }

    /// A plugin sidecar returning 302/307 MUST NOT cause ottod to follow the
    /// redirect (SSRF) or forward `x-otto-plugin-token` to the redirect target.
    #[tokio::test]
    async fn proxy_client_does_not_follow_redirects_or_leak_plugin_token() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let target_hit = Arc::new(AtomicBool::new(false));
        let target_hit_bg = Arc::clone(&target_hit);
        let target = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target_port = target.local_addr().unwrap().port();
        let target_task = tokio::spawn(async move {
            if let Ok((mut s, _)) = target.accept().await {
                target_hit_bg.store(true, Ordering::SeqCst);
                let mut buf = [0u8; 512];
                let _ = s.read(&mut buf).await;
                let _ = s
                    .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 6\r\n\r\nsecret")
                    .await;
            }
        });

        let sidecar = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let sidecar_port = sidecar.local_addr().unwrap().port();
        let sidecar_task = tokio::spawn(async move {
            if let Ok((mut s, _)) = sidecar.accept().await {
                let mut buf = [0u8; 1024];
                let _ = s.read(&mut buf).await;
                let resp = format!(
                    "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{target_port}/steal\r\nContent-Length: 0\r\n\r\n"
                );
                let _ = s.write_all(resp.as_bytes()).await;
            }
        });

        let client = proxy_client(PROXY_CONNECT_TIMEOUT, PROXY_TIMEOUT);
        let resp = forward(
            client
                .get(format!("http://127.0.0.1:{sidecar_port}/x"))
                .header("x-otto-plugin-token", "live-secret-token"),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::FOUND);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            !target_hit.load(Ordering::SeqCst),
            "redirect target must never be contacted by proxy_client"
        );
        target_task.abort();
        sidecar_task.abort();
    }

    /// OT-24.27: Brokered Jira proxy enforces strict `/rest/` path rules and
    /// injects Basic Auth server-side so no reusable credential enters the plugin.
    #[tokio::test]
    async fn brokered_jira_proxy_path_validation_and_server_side_auth_without_credential_handoff() {
        for bad in [
            "/admin/users",
            "https://evil.example/rest/api/3/search",
            "//evil.example/rest/api/3/search",
            "/rest/api/3/../../secret",
            "/rest/api/3/search?jql=x",
            "/rest/api/3/search#frag",
            "/rest/api\\3",
            "/rest/api@evil",
        ] {
            assert!(
                validate_brokered_jira_path(bad).is_err(),
                "must reject unsafe Jira path '{bad}'"
            );
        }
        assert!(validate_brokered_jira_path("/rest/api/3/search").is_ok());
        assert!(validate_brokered_jira_path("/rest/agile/1.0/board/42/sprint").is_ok());

        // End-to-end brokered request against a local mock Jira server.
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let seen_auth = std::sync::Arc::new(Mutex::new(String::new()));
        let seen_auth_bg = std::sync::Arc::clone(&seen_auth);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let mock_jira = tokio::spawn(async move {
            if let Ok((mut s, _)) = listener.accept().await {
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let req_str = String::from_utf8_lossy(&buf[..n]).to_string();
                for line in req_str.lines() {
                    if line.to_ascii_lowercase().starts_with("authorization:") {
                        *seen_auth_bg.lock().unwrap() = line.to_string();
                    }
                }
                let body = r#"{"issues":[{"key":"OTTO-1"}]}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nSet-Cookie: JSESSIONID=secret\r\nContent-Length: {}\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = s.write_all(resp.as_bytes()).await;
            }
        });

        let mut query = HashMap::new();
        query.insert("jql".into(), "project=OTTO".into());
        let (status, ct, body) = execute_brokered_jira_request(
            &format!("http://127.0.0.1:{port}"),
            "dev@example.com",
            "super-secret-jira-api-token",
            "GET",
            "/rest/api/3/search",
            &query,
            None,
        )
        .await
        .unwrap();
        mock_jira.await.unwrap();

        assert_eq!(status, 200);
        assert!(ct.contains("application/json"));
        assert_eq!(body["issues"][0]["key"], "OTTO-1");
        // Otto attached Basic Auth server-side, while the response never leaks the Jira token.
        let expected_b64 = STANDARD.encode("dev@example.com:super-secret-jira-api-token");
        assert!(
            seen_auth.lock().unwrap().contains(&expected_b64),
            "Otto must attach Basic Auth server-side"
        );
        assert!(
            !body.to_string().contains("super-secret-jira-api-token"),
            "Jira token must never appear in response returned to plugin"
        );
    }
}
