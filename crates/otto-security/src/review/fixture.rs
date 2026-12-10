//! Two loopback origins for Security Review tests (also built with the
//! `fixture` feature for otto-server's end-to-end test):
//!
//! * **api** — `POST /api/login` (JSON `{username, password}` for [`ALICE`] or
//!   [`BOB`]) answers a JWT-shaped token in the body (`$.data.token`), the
//!   `x-auth-token` header and the `SESSION` cookie; a token is accepted as a
//!   bearer, an `x-auth` header or that cookie. `GET /api/orders/{id}` has an
//!   IDOR (any account reads any order), `/api/public/orders` needs no login,
//!   `/api/legacy/me` accepts `alg: none` tokens, `/api/echo` reflects the token.
//! * **partner** — every route needs the static header `x-partner-key: `[`PARTNER_TOKEN`];
//!   `HEAD` is 405 by design; `GET /v1/me`.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

pub const ALICE: (&str, &str) = ("alice", "alice-Pa55-7f3c9e");
pub const BOB: (&str, &str) = ("bob", "bob-Pa55-2a81d4");
pub const PARTNER_TOKEN: &str = "partner-static-4b1e2f90aa";
/// Order id → owner (1 = alice, 2 = bob).
const ORDERS: [(u32, u32); 3] = [(1, 1), (2, 2), (3, 1)];

#[derive(Default)]
struct State {
    logins: AtomicUsize,
    tokens: Mutex<HashMap<String, u32>>,
    issued: Mutex<Vec<String>>,
    arrivals: Mutex<Vec<Instant>>,
    review: Mutex<Vec<String>>,
    heard: Mutex<Vec<String>>,
}

pub struct Fixture {
    pub api: SocketAddr,
    pub partner: SocketAddr,
    state: Arc<State>,
}

impl Fixture {
    pub async fn start() -> Self {
        let state = Arc::<State>::default();
        let api = serve(state.clone(), false).await;
        let partner = serve(state.clone(), true).await;
        Self {
            api,
            partner,
            state,
        }
    }

    pub fn api_url(&self) -> String {
        format!("http://{}", self.api)
    }

    pub fn partner_url(&self) -> String {
        format!("http://{}", self.partner)
    }

    /// Login attempts, failed ones included.
    pub fn logins(&self) -> usize {
        self.state.logins.load(Ordering::SeqCst)
    }

    /// Every issued token stops working (the next request gets 401).
    pub fn expire_tokens(&self) {
        self.state.tokens.lock().unwrap().clear();
    }

    pub fn issued_tokens(&self) -> Vec<String> {
        self.state.issued.lock().unwrap().clone()
    }

    /// When each request reached either origin.
    pub fn arrivals(&self) -> Vec<Instant> {
        self.state.arrivals.lock().unwrap().clone()
    }

    /// Every request header value seen, on either origin.
    pub fn header_values(&self) -> Vec<String> {
        self.state.heard.lock().unwrap().clone()
    }

    /// The `x-otto-security-review` values seen.
    pub fn review_headers(&self) -> Vec<String> {
        self.state.review.lock().unwrap().clone()
    }
}

async fn serve(state: Arc<State>, partner: bool) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind fixture");
    let addr = listener.local_addr().expect("fixture addr");
    tokio::spawn(async move {
        while let Ok((sock, _)) = listener.accept().await {
            let state = state.clone();
            tokio::spawn(async move {
                let _ = conn(sock, &state, partner).await;
            });
        }
    });
    addr
}

struct Req {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

type Resp = (u16, Vec<(&'static str, String)>, Value);

async fn conn(sock: TcpStream, state: &State, partner: bool) -> std::io::Result<()> {
    let mut reader = BufReader::new(sock);
    let mut line = String::new();
    reader.read_line(&mut line).await?;
    let mut parts = line.split_whitespace();
    let (method, path) = (
        parts.next().unwrap_or("").to_string(),
        parts.next().unwrap_or("").to_string(),
    );
    let mut headers = HashMap::new();
    loop {
        line.clear();
        if reader.read_line(&mut line).await? == 0 || line.trim().is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    let len = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let mut body = vec![0; len];
    reader.read_exact(&mut body).await?;
    state.arrivals.lock().unwrap().push(Instant::now());
    state
        .heard
        .lock()
        .unwrap()
        .extend(headers.values().cloned());
    if let Some(run) = headers.get("x-otto-security-review") {
        state.review.lock().unwrap().push(run.clone());
    }
    let req = Req {
        method,
        path,
        headers,
        body,
    };
    let (status, extra, json) = if partner {
        partner_route(&req)
    } else {
        api_route(state, &req)
    };
    let text = json.to_string();
    let mut head = format!(
        "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n",
        text.len()
    );
    for (k, v) in extra {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    if req.method != "HEAD" {
        head.push_str(&text);
    }
    let mut sock = reader.into_inner();
    sock.write_all(head.as_bytes()).await?;
    sock.shutdown().await
}

fn partner_route(req: &Req) -> Resp {
    if req.method == "HEAD" {
        return (405, vec![], json!({}));
    }
    if req.headers.get("x-partner-key").map(String::as_str) != Some(PARTNER_TOKEN) {
        return (401, vec![], json!({"error": "unauthorized"}));
    }
    match req.path.as_str() {
        "/v1/me" => (200, vec![], json!({"operator": "ops"})),
        _ => (404, vec![], json!({"error": "not found"})),
    }
}

fn api_route(state: &State, req: &Req) -> Resp {
    let path = req.path.split('?').next().unwrap_or_default();
    let orders = |owner: Option<u32>| -> Vec<Value> {
        ORDERS
            .iter()
            .filter(|(_, o)| owner.is_none_or(|w| w == *o))
            .map(|(id, o)| json!({"id": id, "owner": o}))
            .collect()
    };
    match (req.method.as_str(), path) {
        ("POST", "/api/login") => {
            state.logins.fetch_add(1, Ordering::SeqCst);
            let creds: Value = serde_json::from_slice(&req.body).unwrap_or_default();
            let user = [ALICE, BOB]
                .iter()
                .position(|(u, p)| creds["username"] == *u && creds["password"] == *p);
            let Some(user) = user else {
                return (401, vec![], json!({"error": "bad credentials"}));
            };
            let token = issue(state, user as u32 + 1);
            (
                200,
                vec![
                    ("x-auth-token", token.clone()),
                    ("set-cookie", format!("SESSION={token}; HttpOnly; Path=/")),
                ],
                json!({"data": {"token": token, "user": user + 1}}),
            )
        }
        ("GET", "/api/public/orders") => (200, vec![], json!(orders(None))),
        ("GET", "/api/legacy/me") => {
            let bearer = req
                .headers
                .get("authorization")
                .and_then(|v| v.strip_prefix("Bearer "));
            let claims = bearer.and_then(|t| {
                let mut parts = t.split('.');
                let header: Value =
                    serde_json::from_slice(&super::send::base64url(parts.next()?)?).ok()?;
                let claims: Value =
                    serde_json::from_slice(&super::send::base64url(parts.next()?)?).ok()?;
                (header["alg"] == "none" || state.tokens.lock().unwrap().contains_key(t))
                    .then_some(claims)
            });
            match claims {
                Some(c) => (200, vec![], json!({"id": c["sub"]})),
                None => (401, vec![], json!({"error": "unauthorized"})),
            }
        }
        _ => {
            let Some((user, via, token)) = auth(state, req) else {
                return (401, vec![], json!({"error": "unauthorized"}));
            };
            match path {
                "/api/me" => (200, vec![], json!({"id": user, "via": via})),
                "/api/my/orders" => (200, vec![], json!(orders(Some(user)))),
                "/api/echo" => (
                    200,
                    vec![],
                    json!({"session": token, "message": format!("you sent {token}")}),
                ),
                p => match p
                    .strip_prefix("/api/orders/")
                    .and_then(|id| id.parse::<u32>().ok())
                {
                    // The IDOR: no owner check.
                    Some(id) => match ORDERS.iter().find(|(o, _)| *o == id) {
                        Some((id, owner)) => (200, vec![], json!({"id": id, "owner": owner})),
                        None => (404, vec![], json!({"error": "not found"})),
                    },
                    None => (404, vec![], json!({"error": "not found"})),
                },
            }
        }
    }
}

fn auth(state: &State, req: &Req) -> Option<(u32, &'static str, String)> {
    let h = |k: &str| req.headers.get(k).cloned();
    let (via, token) = if let Some(t) =
        h("authorization").and_then(|v| v.strip_prefix("Bearer ").map(str::to_string))
    {
        ("bearer", t)
    } else if let Some(t) = h("x-auth") {
        ("header", t)
    } else {
        let cookie = h("cookie")?;
        let t = cookie
            .split(';')
            .find_map(|c| c.trim().strip_prefix("SESSION=").map(str::to_string))?;
        ("cookie", t)
    };
    let user = *state.tokens.lock().unwrap().get(&token)?;
    Some((user, via, token))
}

fn issue(state: &State, user: u32) -> String {
    let mut issued = state.issued.lock().unwrap();
    let n = issued.len();
    let exp = chrono::Utc::now().timestamp() + 3600;
    let token = format!(
        "{}.{}.sig{n:04}",
        b64(br#"{"alg":"HS256","typ":"JWT"}"#),
        b64(json!({"sub": user, "exp": exp, "n": n})
            .to_string()
            .as_bytes())
    );
    issued.push(token.clone());
    state.tokens.lock().unwrap().insert(token.clone(), user);
    token
}

/// Unpadded base64url.
pub fn b64(bytes: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}
