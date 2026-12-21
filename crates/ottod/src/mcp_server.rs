//! `ottod mcp-server` — the OUTWARD "Otto as an MCP server".
//!
//! By default an external agent launches this over stdio with an `OTTO_API_TOKEN` that is a
//! restricted `kind='mcp'` token (minted in the MCP Control Plane UI). It speaks
//! newline-delimited JSON-RPC 2.0 and exposes the `otto.*` tools. Every
//! `tools/call` is forwarded to `POST /api/v1/mcp/otto-tools/invoke`, which is the
//! sole tool execution route. The control plane governs (enabled?
//! allowlisted? dangerous→approval?), audits, and executes each call. `tools/list`
//! reflects the currently-enabled tool set from `GET /api/v1/mcp/otto-server`.
//!
//! With `--remote <origin> --fingerprint <sha256>` the bridge uses the paired
//! computer’s dedicated credential and only its governed MCP HTTP endpoint.
//!
//! **MCP profiles.** `--profile <id>[,<id>]` (or `OTTO_MCP_PROFILE`) attaches
//! this connection as one profile ("Otto · Database"): `tools/list` shows only
//! that profile's tools and a call outside it is refused naming the profile,
//! before it reaches the daemon (`otto_mcp::profiles`). Without it, every
//! enabled tool — the connection exactly as before.

mod remote;

use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncWriteExt, BufReader};

use otto_server::mcp_profiles::ToolFilter;

use crate::config::Config;

const PROTOCOL_VERSION: &str = "2024-11-05";
const CALL_TIMEOUT: Duration = Duration::from_secs(35);

/// One stdio process serves one client. Display metadata is advisory. The
/// daemon still authenticates the connection using its scoped bearer token.
struct ClientInfo {
    instance: String,
    headers: std::sync::OnceLock<reqwest::header::HeaderMap>,
    contacted: std::sync::atomic::AtomicBool,
}

impl Default for ClientInfo {
    fn default() -> Self {
        Self {
            instance: uuid::Uuid::new_v4().to_string(),
            headers: std::sync::OnceLock::new(),
            contacted: std::sync::atomic::AtomicBool::new(false),
        }
    }
}

impl ClientInfo {
    fn initialize(&self, msg: &Value) {
        self.headers.get_or_init(|| {
            let mut headers = reqwest::header::HeaderMap::new();
            for (field, header) in [
                ("name", "x-otto-client-name"),
                ("version", "x-otto-client-version"),
            ] {
                let Some(text) = msg["params"]["clientInfo"][field].as_str() else {
                    continue;
                };
                let text = text.trim();
                if (1..=96).contains(&text.len())
                    && text.is_ascii()
                    && !text.bytes().any(|b| b.is_ascii_control())
                {
                    if let Ok(value) = reqwest::header::HeaderValue::from_str(text) {
                        headers.insert(header, value);
                    }
                }
            }
            headers
        });
    }

    fn tag(
        &self,
        request: reqwest::RequestBuilder,
        transport: &'static str,
    ) -> reqwest::RequestBuilder {
        self.contacted
            .store(true, std::sync::atomic::Ordering::Relaxed);
        let request = request
            .header("x-otto-client-transport", transport)
            .header("x-otto-client-instance-id", &self.instance);
        match self.headers.get() {
            Some(headers) => request.headers(headers.clone()),
            None => request,
        }
    }

    /// Only local helpers may retire explicitly. Crash and disconnect recovery
    /// uses the daemon's lease expiry, including when the daemon is upgrading.
    async fn retire_local(&self, http: &reqwest::Client, base: &str, token: &str) {
        if !self.contacted.load(std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        let url = format!(
            "{}/api/v1/mcp/sessions/{}/retire",
            base.trim_end_matches('/'),
            self.instance
        );
        let _ = http
            .post(url)
            .header("x-otto-client-instance-id", &self.instance)
            .bearer_auth(token)
            .timeout(Duration::from_secs(1))
            .send()
            .await;
    }
}

struct Ctx {
    client_info: ClientInfo,
    http: reqwest::Client,
    base: String,
    token: String,
    /// `--profile` / `OTTO_MCP_PROFILE` (comma-separated ids); `None` ⇒ all.
    profiles: Option<String>,
}

/// Hard cap on JSON HTTP response bodies read by the stdio MCP bridge (32 MiB).
const MAX_DAEMON_BODY_BYTES: usize = 32 * 1024 * 1024;

async fn read_bounded_body(mut resp: reqwest::Response) -> Result<String, String> {
    if let Some(cl) = resp.content_length() {
        if cl > MAX_DAEMON_BODY_BYTES as u64 {
            return Err(format!(
                "response exceeds {} MiB limit",
                MAX_DAEMON_BODY_BYTES / (1024 * 1024)
            ));
        }
    }
    let mut bytes = Vec::with_capacity(
        resp.content_length()
            .map(|n| (n as usize).min(1024 * 1024))
            .unwrap_or(0),
    );
    while let Some(chunk) = resp.chunk().await.map_err(|e| format!("read body: {e}"))? {
        if bytes.len().saturating_add(chunk.len()) > MAX_DAEMON_BODY_BYTES {
            return Err(format!(
                "response exceeds {} MiB limit",
                MAX_DAEMON_BODY_BYTES / (1024 * 1024)
            ));
        }
        bytes.extend_from_slice(&chunk);
    }
    String::from_utf8(bytes).map_err(|e| format!("non-UTF-8 response body: {e}"))
}

impl Ctx {
    async fn get_json(&self, path: &str) -> Result<Value, String> {
        let url = format!("{}/api/v1{}", self.base.trim_end_matches('/'), path);
        let resp = self
            .client_info
            .tag(self.http.get(&url), "local_stdio")
            .bearer_auth(&self.token)
            .send()
            .await
            .map_err(|e| format!("request failed: {e}"))?;
        let status = resp.status();
        let body = read_bounded_body(resp).await?;
        if !status.is_success() {
            return Err(format!(
                "daemon returned {status}: {}",
                body.chars().take(300).collect::<String>()
            ));
        }
        serde_json::from_str(&body).map_err(|e| format!("parse json: {e}"))
    }

    async fn post_json(&self, path: &str, body: &Value, within: Duration) -> Result<Value, String> {
        let url = format!("{}/api/v1{}", self.base.trim_end_matches('/'), path);
        let resp = self
            .client_info
            .tag(self.http.post(&url), "local_stdio")
            .bearer_auth(&self.token)
            .timeout(within)
            .json(body)
            .send()
            .await
            .map_err(|e| format!("request failed: {e}"))?;
        let status = resp.status();
        let text = read_bounded_body(resp).await?;
        if !status.is_success() {
            return Err(format!(
                "daemon returned {status}: {}",
                text.chars().take(300).collect::<String>()
            ));
        }
        serde_json::from_str(&text).map_err(|e| format!("parse json: {e}"))
    }

    /// The MCP `tools/list`: the otto.* specs filtered to the enabled set.
    /// When a connection `--profile` is set, fails CLOSED (lists no tools) if
    /// the daemon cannot resolve the profile filter.
    async fn tools_list(&self) -> Value {
        let mut filter = None;
        let enabled: Option<Vec<String>> = match self.get_json(&self.enabled_path()).await {
            Ok(v) => {
                filter = self.filter_in(&v);
                if self.profiles.is_some() && filter.is_none() {
                    return json!({ "tools": [] });
                }
                v.get("enabled").and_then(Value::as_array).map(|names| {
                    names
                        .iter()
                        .filter_map(|n| n.as_str().map(str::to_string))
                        .collect()
                })
            }
            Err(_) => {
                if self.profiles.is_some() {
                    return json!({ "tools": [] });
                }
                self.get_json("/mcp/otto-server").await.ok().and_then(|v| {
                    v.get("tools").and_then(Value::as_array).map(|tools| {
                        tools
                            .iter()
                            .filter(|t| t.get("enabled").and_then(Value::as_bool).unwrap_or(false))
                            .filter_map(|t| {
                                t.get("name").and_then(Value::as_str).map(str::to_string)
                            })
                            .collect()
                    })
                })
            }
        };
        let enabled_set: Option<std::collections::HashSet<&str>> = enabled
            .as_ref()
            .map(|e| e.iter().map(String::as_str).collect());
        let tools: Vec<Value> = otto_server::mcp_outward::otto_tool_specs_cached()
            .iter()
            .filter(|s| {
                let name = s.get("name").and_then(Value::as_str).unwrap_or("");
                enabled_set
                    .as_ref()
                    .map(|e| e.contains(name))
                    .unwrap_or(true)
                    && filter.as_ref().is_none_or(|f: &ToolFilter| f.allows(name))
            })
            .map(|s| {
                json!({
                    "name": s["name"],
                    "description": s["description"],
                    "inputSchema": s["inputSchema"],
                })
            })
            .collect();
        json!({ "tools": tools })
    }

    /// The enable-list read, resolving this connection's profile when set.
    fn enabled_path(&self) -> String {
        match &self.profiles {
            Some(p) => format!(
                "/mcp/otto-server/enabled?profiles={}",
                Self::encode_query_val(p)
            ),
            None => "/mcp/otto-server/enabled".to_string(),
        }
    }

    fn encode_query_val(s: &str) -> String {
        const HEX: &[u8; 16] = b"0123456789ABCDEF";
        let mut out = String::with_capacity(s.len());
        for b in s.bytes() {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b',') {
                out.push(b as char);
            } else {
                out.push('%');
                out.push(HEX[(b >> 4) as usize] as char);
                out.push(HEX[(b & 0x0F) as usize] as char);
            }
        }
        out
    }

    /// The resolved profile filter of an enable-list answer (only when this
    /// connection asked for one).
    fn filter_in(&self, v: &Value) -> Option<ToolFilter> {
        self.profiles.as_ref()?;
        serde_json::from_value(v.get("profile")?.clone()).ok()
    }

    /// The MCP `tools/call`: forward to the governed choke point — unless the
    /// connection's profile leaves the tool out. Fails CLOSED when a profile is
    /// configured and cannot be resolved from the daemon.
    async fn tools_call(&self, name: &str, args: &Value) -> Value {
        if self.profiles.is_some() {
            let v = match self.get_json(&self.enabled_path()).await {
                Ok(v) => v,
                Err(e) => {
                    return tool_result(
                        &json!({ "error": format!("cannot verify MCP profile restriction: {e}") }),
                        true,
                    );
                }
            };
            let Some(f) = self.filter_in(&v) else {
                return tool_result(
                    &json!({ "error": "daemon did not resolve the configured MCP profile" }),
                    true,
                );
            };
            if !f.allows(name) {
                return tool_result(&json!({ "error": f.denial(name) }), true);
            }
        }
        let mut payload = json!({ "tool": name, "arguments": args });
        if let Some(p) = &self.profiles {
            payload["profile"] = json!(p);
        }
        let res = self
            .post_json(
                "/mcp/otto-tools/invoke",
                &payload,
                invoke_timeout(name, args),
            )
            .await;
        match res {
            Ok(v) => {
                let executed = v.get("executed").and_then(Value::as_bool).unwrap_or(false);
                let decision = v.get("decision").and_then(Value::as_str).unwrap_or("");
                let is_error = decision == "denied"
                    || decision == "error"
                    || v.get("is_error").and_then(Value::as_bool).unwrap_or(false);
                // Surface the whole governed envelope to the agent so it can see a
                // denial reason / pending-approval id / the tool content.
                let _ = executed;
                tool_result(&v, is_error)
            }
            Err(e) => tool_result(&json!({ "error": e }), true),
        }
    }
}

/// How long one `tools/call` may take: the daemon's own per-tool self-call
/// budget (up to 180 s for an automation) plus slack. The flat 35 s cut long
/// tools off while the daemon ran on — the agent saw a failure, retried, and
/// the tool ran twice.
fn invoke_timeout(name: &str, args: &Value) -> Duration {
    if name == otto_mcp::code_mode::EXECUTE {
        return otto_mcp::code_mode::TIMEOUT + Duration::from_secs(15);
    }
    let short = name.strip_prefix("otto.").unwrap_or(name);
    otto_server::mcp_outward::call_timeout(short, args) + Duration::from_secs(15)
}

fn tool_result(value: &Value, is_error: bool) -> Value {
    let text = serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string());
    json!({ "content": [ { "type": "text", "text": text } ], "isError": is_error })
}

fn rpc_ok(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}
fn rpc_err(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message.into() } })
}

async fn handle(ctx: &Ctx, msg: Value) -> Option<Value> {
    let method = msg.get("method").and_then(|v| v.as_str()).unwrap_or("");
    let id = msg.get("id").cloned();
    // A notification (no `id`) is never answered — and never EXECUTES
    // anything: an id-less `tools/call` used to run the governed tool with
    // nobody receiving its result, then reply with `"id": null`.
    id.as_ref()?;
    if method == "initialize" {
        ctx.client_info.initialize(&msg);
    }
    match method {
        "initialize" => Some(rpc_ok(
            id.unwrap_or(Value::Null),
            json!({
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "otto", "version": env!("CARGO_PKG_VERSION") }
            }),
        )),
        "notifications/initialized" | "initialized" => None,
        "ping" => Some(rpc_ok(id.unwrap_or(Value::Null), json!({}))),
        "tools/list" => Some(rpc_ok(id.unwrap_or(Value::Null), ctx.tools_list().await)),
        "tools/call" => {
            let id = id.unwrap_or(Value::Null);
            let params = msg.get("params");
            let name = params
                .and_then(|p| p.get("name"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let empty = Value::Object(serde_json::Map::new());
            let args = params.and_then(|p| p.get("arguments")).unwrap_or(&empty);
            Some(rpc_ok(id, ctx.tools_call(name, args).await))
        }
        _ => Some(rpc_err(
            id.unwrap_or(Value::Null),
            -32601,
            format!("method not found: {method}"),
        )),
    }
}

fn local_client(profiles: Option<String>) -> Result<Ctx, String> {
    let token = std::env::var("OTTO_API_TOKEN").unwrap_or_default();
    if token.is_empty() {
        return Err("OTTO_API_TOKEN not set (mint a restricted MCP token in the MCP Control Plane → Otto Server tab)".into());
    }
    let base = std::env::var("OTTO_MCP_BASE")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("http://127.0.0.1:{}", Config::load().port));

    let http = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(CALL_TIMEOUT)
        .build()
        .map_err(|e| format!("build http client: {e}"))?;
    Ok(Ctx {
        client_info: ClientInfo::default(),
        http,
        base,
        token,
        profiles,
    })
}

enum Bridge {
    Local(Ctx),
    Remote(remote::Client),
}

pub async fn run() -> Result<(), String> {
    let options = Options::parse(std::env::args().skip(2))?;
    let profiles = connection_profiles(
        options
            .profile
            .or_else(|| std::env::var("OTTO_MCP_PROFILE").ok()),
    )?;
    let bridge = match options.remote {
        Some(target) => {
            let mut client = target.connect(profiles.as_deref())?;
            if options.code_mode {
                client.use_code_mode();
            }
            Bridge::Remote(client)
        }
        None if options.code_mode => {
            Bridge::Remote(remote::Client::local_code(local_client(profiles)?)?)
        }
        None => Bridge::Local(local_client(profiles)?),
    };

    let result = serve(&bridge).await;
    match bridge {
        Bridge::Local(ctx) => {
            ctx.client_info
                .retire_local(&ctx.http, &ctx.base, &ctx.token)
                .await
        }
        Bridge::Remote(client) => client.retire().await,
    }
    result
}

async fn serve(bridge: &Bridge) -> Result<(), String> {
    let stdin = tokio::io::stdin();
    let mut reader = BufReader::new(stdin);
    let mut stdout = tokio::io::stdout();
    let mut buf = Vec::new();
    loop {
        match crate::mcp_tools::read_bounded_line(
            &mut reader,
            &mut buf,
            crate::mcp_tools::MAX_LINE_BYTES,
        )
        .await
        .map_err(|e| format!("read stdin: {e}"))?
        {
            crate::mcp_tools::BoundedLine::Eof => break,
            crate::mcp_tools::BoundedLine::TooLong => {
                write_line(
                    &mut stdout,
                    &rpc_err(
                        Value::Null,
                        -32700,
                        format!(
                            "request exceeds {} byte limit",
                            crate::mcp_tools::MAX_LINE_BYTES
                        ),
                    ),
                )
                .await?;
                continue;
            }
            crate::mcp_tools::BoundedLine::Line => {}
        }
        let line = match std::str::from_utf8(&buf) {
            Ok(s) => s,
            Err(e) => {
                write_line(
                    &mut stdout,
                    &rpc_err(Value::Null, -32700, format!("parse error: {e}")),
                )
                .await?;
                continue;
            }
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let msg: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                write_line(
                    &mut stdout,
                    &rpc_err(Value::Null, -32700, format!("parse error: {e}")),
                )
                .await?;
                continue;
            }
        };
        let response = match bridge {
            Bridge::Local(ctx) => handle(ctx, msg).await,
            Bridge::Remote(client) => client.handle(msg).await,
        };
        if let Some(resp) = response {
            write_line(&mut stdout, &resp).await?;
        }
    }
    Ok(())
}

/// The connection's profile ids from a raw `--profile` / `OTTO_MCP_PROFILE`
/// value, parsed like the HTTP path (`otto_mcp::profiles::parse_ids`: each id
/// trimmed, blanks dropped), so `"database, issues"` names both profiles.
/// Fails CLOSED: an id with any character outside `[A-Za-z0-9_-]` is an error
/// naming it — the connection must never silently fall back to "no profile"
/// (every enabled tool) when the person asked for a narrowed one. An absent or
/// all-blank value means no profile.
fn connection_profiles(raw: Option<String>) -> Result<Option<String>, String> {
    let Some(raw) = raw else { return Ok(None) };
    let ids = otto_mcp::profiles::parse_ids(&raw);
    if let Some(bad) = ids.iter().find(|id| {
        !id.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_".contains(c))
    }) {
        return Err(format!(
            "invalid MCP profile id {bad:?} in --profile / OTTO_MCP_PROFILE \
             (ids are letters, digits, '-' and '_', comma-separated)"
        ));
    }
    Ok((!ids.is_empty()).then(|| ids.join(",")))
}

struct Options {
    code_mode: bool,
    profile: Option<String>,
    remote: Option<remote::Target>,
}

impl Options {
    // A typo, partial pairing or ambiguous duplicate must never silently connect
    // to the local daemon with the local token.
    fn parse(mut args: impl Iterator<Item = String>) -> Result<Self, String> {
        let mut code_mode = false;
        let mut profile = None;
        let mut origin = None;
        let mut fingerprint = None;
        while let Some(arg) = args.next() {
            let (name, inline) = arg
                .split_once('=')
                .map_or((arg.as_str(), None), |(k, v)| (k, Some(v.to_owned())));
            if name == "--code-mode" && inline.is_none() && !code_mode {
                code_mode = true;
                continue;
            }
            let slot = match name {
                "--profile" => &mut profile,
                "--remote" => &mut origin,
                "--fingerprint" => &mut fingerprint,
                _ => {
                    return Err("expected --code-mode, --profile, --remote or --fingerprint".into())
                }
            };
            if slot.is_some() {
                return Err(format!("duplicate {name}"));
            }
            *slot = Some(
                inline
                    .or_else(|| args.next())
                    .filter(|v| !v.starts_with("--") && !v.trim().is_empty())
                    .ok_or_else(|| format!("missing {name} value"))?,
            );
        }
        let remote = match (origin, fingerprint) {
            (Some(origin), Some(pin)) => Some(remote::Target::new(&origin, &pin)?),
            (None, None) => None,
            _ => return Err("remote MCP requires both --remote and --fingerprint".into()),
        };
        Ok(Self {
            profile,
            remote,
            code_mode,
        })
    }
}

async fn write_line(stdout: &mut tokio::io::Stdout, value: &Value) -> Result<(), String> {
    let mut buf = serde_json::to_vec(value).map_err(|e| format!("encode: {e}"))?;
    buf.push(b'\n');
    stdout
        .write_all(&buf)
        .await
        .map_err(|e| format!("write: {e}"))?;
    stdout.flush().await.map_err(|e| format!("flush: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> Ctx {
        // Nothing listens here: a request that went out would fail, not hang.
        Ctx {
            client_info: ClientInfo::default(),
            http: reqwest::Client::new(),
            base: "http://127.0.0.1:9".into(),
            token: "t".into(),
            profiles: None,
        }
    }

    #[tokio::test]
    async fn notifications_are_never_answered_or_executed() {
        let call = json!({"jsonrpc": "2.0", "method": "tools/call",
            "params": {"name": "otto.list_repos", "arguments": {}}});
        assert_eq!(handle(&ctx(), call).await, None);
        let ping = json!({"jsonrpc": "2.0", "method": "ping"});
        assert_eq!(handle(&ctx(), ping).await, None);
        let req = json!({"jsonrpc": "2.0", "id": 7, "method": "ping"});
        assert_eq!(handle(&ctx(), req).await.unwrap()["id"], 7);
    }

    #[tokio::test]
    async fn stdio_identity_follows_each_client_from_initialize_to_catalog_and_call() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let app = axum::Router::new().fallback(
            move |uri: axum::http::Uri, headers: axum::http::HeaderMap| {
                tx.send((uri.path().to_owned(), headers)).unwrap();
                async { axum::Json(json!({"enabled":["otto.list_repos"],"executed":true})) }
            },
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let mut instances = std::collections::HashSet::new();
        for name in ["claude-code", "codex-cli", "claude-code"] {
            let c = Ctx {
                base: base.clone(),
                http: reqwest::Client::builder().no_proxy().build().unwrap(),
                ..ctx()
            };
            let init = json!({"id":1,"method":"initialize","params":{
                "clientInfo":{"name":name,"version":"1.0"}
            }});
            handle(&c, init).await.unwrap();
            handle(&c, json!({"id":2,"method":"tools/list"}))
                .await
                .unwrap();
            let call = json!({"id":3,"method":"tools/call","params":{"name":"otto.list_repos"}});
            let reply = handle(&c, call).await.unwrap();
            assert_eq!(reply["result"]["isError"], false);
            let instance = &c.client_info.instance;
            assert!(instances.insert(instance.clone()));
            c.client_info.retire_local(&c.http, &c.base, &c.token).await;
            for path in [
                "/api/v1/mcp/otto-server/enabled",
                "/api/v1/mcp/otto-tools/invoke",
            ] {
                let (actual, headers) = rx.try_recv().unwrap();
                assert_eq!(actual, path);
                assert_eq!(headers["x-otto-client-instance-id"], instance.as_str());
                assert_eq!(headers["x-otto-client-name"], name);
                assert_eq!(headers["x-otto-client-version"], "1.0");
                assert_eq!(headers["x-otto-client-transport"], "local_stdio");
                assert_eq!(headers["authorization"], "Bearer t");
            }
            let (actual, headers) = rx.try_recv().unwrap();
            assert_eq!(actual, format!("/api/v1/mcp/sessions/{instance}/retire"));
            assert_eq!(headers["x-otto-client-instance-id"], instance.as_str());
            assert_eq!(headers["authorization"], "Bearer t");
        }
        server.abort();
    }

    #[test]
    fn malformed_client_metadata_cannot_break_outbound_requests() {
        let info = ClientInfo::default();
        info.initialize(&json!({"params":{"clientInfo":{"name":"bad\r\nx-injected: yes","version":"v".repeat(97)}}}));
        let req = info
            .tag(ctx().http.get("http://127.0.0.1/"), "local_stdio")
            .build()
            .unwrap();
        assert!(!req.headers().contains_key("x-otto-client-name"));
        assert!(!req.headers().contains_key("x-otto-client-version"));
        assert!(!req.headers().contains_key("x-injected"));
    }

    #[test]
    fn a_connection_profile_is_named_by_flag_and_resolved_by_the_daemon() {
        let profile = |v: &[&str]| {
            Options::parse(v.iter().map(|s| s.to_string()))
                .unwrap()
                .profile
        };
        assert_eq!(
            profile(&["--profile", "database"]).as_deref(),
            Some("database")
        );
        assert_eq!(
            profile(&["--profile=git,cloud"]).as_deref(),
            Some("git,cloud")
        );
        assert_eq!(profile(&[]), None);
        let mut c = ctx();
        assert_eq!(c.enabled_path(), "/mcp/otto-server/enabled");
        let answer = json!({"profile": {"ids": ["database"], "label": "Database",
            "profiles": [{"id": "database", "name": "Database", "groups": ["database"]}]}});
        assert_eq!(c.filter_in(&answer), None, "no profile asked ⇒ no filter");
        c.profiles = Some("database".into());
        assert_eq!(
            c.enabled_path(),
            "/mcp/otto-server/enabled?profiles=database"
        );
        let f = c.filter_in(&answer).unwrap();
        assert!(f.allows("otto.query_db_readonly") && !f.allows("otto.create_pr"));
        assert!(f.denial("otto.create_pr").contains("\"Database\""));
    }

    #[test]
    fn a_profile_value_is_trimmed_per_id_and_a_bad_id_fails_closed() {
        let p = |v: &str| connection_profiles(Some(v.into()));
        assert_eq!(
            p("database, issues").unwrap().as_deref(),
            Some("database,issues")
        );
        assert_eq!(p(" git ,, cloud\n").unwrap().as_deref(), Some("git,cloud"));
        assert_eq!(p("  ").unwrap(), None, "blank ⇒ no profile asked");
        assert_eq!(connection_profiles(None).unwrap(), None);
        // A stray character must never widen the connection to every tool.
        let err = p("database, is.sues").unwrap_err();
        assert!(err.contains("\"is.sues\""), "{err}");
        assert!(p("data base").is_err());
    }

    #[test]
    fn long_tools_get_their_daemon_budget() {
        let args = json!({});
        assert!(invoke_timeout("otto.api_run_automation", &args) > Duration::from_secs(180));
        assert!(invoke_timeout("api_run_automation", &args) > Duration::from_secs(180));
        assert!(invoke_timeout("otto.list_repos", &args) >= Duration::from_secs(30));
    }

    #[tokio::test]
    async fn profile_enforcement_fails_closed_on_error_or_missing_profile() {
        // 1. Daemon unreachable: tools/list is empty and tools/call refuses.
        let mut unreachable = ctx();
        unreachable.profiles = Some("database".into());
        assert_eq!(unreachable.tools_list().await["tools"], json!([]));
        let call_err = unreachable.tools_call("otto.list_repos", &json!({})).await;
        assert_eq!(call_err["isError"], true);

        // 2. Daemon returns 200 without a `profile` object (unknown/dropped profile):
        //    must fail closed and NEVER reach `/mcp/otto-tools/invoke`.
        use std::sync::{Arc, Mutex};
        let invokes: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let invokes_bg = Arc::clone(&invokes);
        let app = axum::Router::new().fallback(
            move |axum::extract::OriginalUri(uri): axum::extract::OriginalUri| {
                let invokes = Arc::clone(&invokes_bg);
                async move {
                    let path = uri.path().to_string();
                    if path.ends_with("/mcp/otto-server/enabled") {
                        axum::Json(json!({
                            "enabled": ["otto.list_repos"],
                            "profile": null
                        }))
                    } else {
                        invokes.lock().unwrap().push(path);
                        axum::Json(json!({"decision": "allowed", "executed": true}))
                    }
                }
            },
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let c = Ctx {
            client_info: ClientInfo::default(),
            http: reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap(),
            base: format!("http://{addr}"),
            token: "t".into(),
            profiles: Some("missing-profile".into()),
        };
        assert_eq!(c.tools_list().await["tools"], json!([]));
        let res = c.tools_call("otto.list_repos", &json!({})).await;
        assert_eq!(res["isError"], true);
        assert!(
            invokes.lock().unwrap().is_empty(),
            "invoke endpoint must never be called when profile fails to resolve"
        );
        srv.abort();
    }

    #[tokio::test]
    async fn mcp_server_bounded_line_rejects_oversized_input() {
        let mut reader = BufReader::new(std::io::Cursor::new(b"abcdefghij\n{\"ok\":1}\n"));
        let mut buf = Vec::new();
        assert_eq!(
            crate::mcp_tools::read_bounded_line(&mut reader, &mut buf, 5)
                .await
                .unwrap(),
            crate::mcp_tools::BoundedLine::TooLong
        );
        assert!(buf.is_empty());
        assert_eq!(
            crate::mcp_tools::read_bounded_line(&mut reader, &mut buf, 32)
                .await
                .unwrap(),
            crate::mcp_tools::BoundedLine::Line
        );
        assert_eq!(std::str::from_utf8(&buf).unwrap().trim(), "{\"ok\":1}");
    }

    #[test]
    fn enabled_path_percent_encodes_profiles_query_param() {
        let mut c = ctx();
        c.profiles = Some("git,issues&admin=1#frag 2%".into());
        assert_eq!(
            c.enabled_path(),
            "/mcp/otto-server/enabled?profiles=git,issues%26admin%3D1%23frag%202%25"
        );
    }
}
