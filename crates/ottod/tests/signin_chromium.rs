//! A whole sign-in in a real Chromium, through the real daemon: Cloudflare
//! Access, an Entra-like login with a number to approve, and a Jenkins behind
//! the gate. Then the session ends: once Otto may renew it in silence, once the
//! provider wants the person.
//!
//! The gate, the login and Jenkins are one server in this process. The daemon is
//! the product as built; only the operating system's view of the world is the
//! test's (signin_chromium/net.c): three names lead here, all others nowhere.
//!
//! Run it on a Mac, with a Chromium that is there already:
//!
//! OTTO_TEST_CHROME_BIN="$HOME/Library/Caches/ms-playwright/chromium-<n>/chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing" \
//!   cargo test -p ottod --test signin_chromium -- --ignored --nocapture
#![cfg(target_os = "macos")]
#![allow(clippy::disallowed_methods)] // a test may block while it sets the stage

use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{header, HeaderMap, Method, StatusCode, Uri};
use axum::response::{Html, IntoResponse, Response};
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;
use rustls::crypto::aws_lc_rs;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const JENKINS: &str = "jenkins.otto-e2e.example";
const TEAM: &str = "otto-e2e.cloudflareaccess.com";
const LOGIN: &str = "login.microsoftonline.com";
const USER: &str = "person@otto-e2e.example";
const PASSWORD: &str = "correct horse battery 7";

// -- The outside world ---------------------------------------------------------

/// One request that reached the outside.
#[derive(Clone, Debug)]
struct Seen {
    host: String,
    method: String,
    path: String,
    query: String,
    body: String,
    cookie: String,
}

struct Flow {
    back: String,
    state: String,
    number: String,
    approved: bool,
}

#[derive(Default)]
struct Outside {
    seen: Vec<Seen>,
    flows: Vec<Flow>,
    /// The browser sessions of the login ("stay signed in").
    sessions: Vec<String>,
    /// Passes that open Jenkins, with their end (unix seconds).
    passes: HashMap<String, i64>,
    /// Seconds the next pass lasts.
    pass_lasts: i64,
    /// The provider wants the second factor again.
    wants_2fa: bool,
    made: usize,
}

type World = Arc<Mutex<Outside>>;

fn query(q: &str) -> HashMap<String, String> {
    reqwest::Url::parse(&format!("https://x/?{q}"))
        .unwrap()
        .query_pairs()
        .into_owned()
        .collect()
}

fn encoded(pairs: &[(&str, &str)]) -> String {
    let mut url = reqwest::Url::parse("https://x/").unwrap();
    url.query_pairs_mut().extend_pairs(pairs);
    url.query().unwrap().to_string()
}

fn to(location: &str) -> Response {
    (StatusCode::FOUND, [(header::LOCATION, location)]).into_response()
}

fn cookie(headers: &str, name: &str) -> Option<String> {
    headers.split("; ").find_map(|c| {
        let (n, v) = c.split_once('=')?;
        (n == name).then(|| v.to_string())
    })
}

fn page(title: &str, body: &str) -> Response {
    Html(format!(
        "<!doctype html><html lang=en><head><meta charset=utf-8><title>{title}</title></head><body>{body}</body></html>"
    ))
    .into_response()
}

async fn outside(
    State(world): State<World>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let text = |n: header::HeaderName| {
        let all: Vec<_> = headers
            .get_all(n)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .collect();
        all.join("; ")
    };
    // HTTP/2 has the host in the address.
    let host = uri
        .host()
        .map_or_else(|| text(header::HOST), str::to_string);
    let seen = Seen {
        host,
        method: method.to_string(),
        path: uri.path().to_string(),
        query: uri.query().unwrap_or_default().to_string(),
        body: String::from_utf8_lossy(&body).into_owned(),
        cookie: text(header::COOKIE),
    };
    let mut w = world.lock().unwrap();
    w.seen.push(seen.clone());
    match seen.host.as_str() {
        JENKINS => w.jenkins(&seen, &text(header::AUTHORIZATION)),
        TEAM => w.team(&seen),
        LOGIN => w.login(&seen),
        _ => StatusCode::MISDIRECTED_REQUEST.into_response(),
    }
}

impl Outside {
    /// Jenkins, with Cloudflare in front of it.
    fn jenkins(&mut self, r: &Seen, basic: &str) -> Response {
        let now = chrono::Utc::now().timestamp();
        if r.path == "/cdn-cgi/access/authorized" {
            let pass = query(&r.query)["token"].clone();
            let lasts = self.passes[&pass] - now;
            let set = |n: &str, v: &str| {
                let c =
                    format!("{n}={v}; Path=/; Secure; HttpOnly; SameSite=None; Max-Age={lasts}");
                (header::SET_COOKIE, c)
            };
            let mut out = to("/");
            for (n, v) in [
                set("CF_Authorization", &pass),
                set("CF_Binding", &format!("bound-{}", pass.len())),
            ] {
                out.headers_mut().append(n, v.parse().unwrap());
            }
            return out;
        }
        let passed = cookie(&r.cookie, "CF_Authorization").is_some_and(|p| {
            self.passes.get(&p).is_some_and(|end| *end > now)
                && cookie(&r.cookie, "CF_Binding") == Some(format!("bound-{}", p.len()))
        });
        if !passed {
            let q = encoded(&[("kid", "aud"), ("redirect_url", "/")]);
            return to(&format!(
                "https://{TEAM}/cdn-cgi/access/login/{JENKINS}?{q}"
            ));
        }
        if r.path == "/" {
            return page("Dashboard [Jenkins]", "<h1>Welcome to Jenkins!</h1>");
        }
        let token = format!("Basic {}", STANDARD.encode("ci:jenkins-token"));
        if r.path != "/api/json" {
            return StatusCode::NOT_FOUND.into_response();
        }
        if basic != token {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        let job = json!({
            "_class": "org.jenkinsci.plugins.workflow.job.WorkflowJob",
            "name": "nightly", "fullName": "nightly", "color": "blue",
        });
        let root = json!({"_class": "hudson.model.Hudson", "mode": "NORMAL", "jobs": [job]});
        ([("x-jenkins", "2.504.1")], axum::Json(root)).into_response()
    }

    /// Cloudflare Access' team page: one provider.
    fn team(&mut self, r: &Seen) -> Response {
        let callback = format!("https://{TEAM}/cdn-cgi/access/callback");
        let q = query(&r.query);
        match r.path.as_str() {
            "/cdn-cgi/access/sso/oidc/1" => {
                self.made += 1;
                let q = encoded(&[
                    ("client_id", "cloudflare"),
                    ("response_type", "code"),
                    ("redirect_uri", &callback),
                    ("scope", "openid profile email"),
                    ("state", &format!("state {}", self.made)),
                ]);
                to(&format!("https://{LOGIN}/tenant/oauth2/v2.0/authorize?{q}"))
            }
            "/cdn-cgi/access/callback" if q.contains_key("code") => {
                self.made += 1;
                let end = chrono::Utc::now().timestamp() + self.pass_lasts;
                let claims = json!({"exp": end, "email": USER, "n": self.made}).to_string();
                let pass = format!("e30.{}.signature", URL_SAFE_NO_PAD.encode(claims));
                self.passes.insert(pass.clone(), end);
                let q = encoded(&[("token", &pass)]);
                to(&format!("https://{JENKINS}/cdn-cgi/access/authorized?{q}"))
            }
            p if p.starts_with("/cdn-cgi/access/login/") => page(
                "Sign in ・ Cloudflare Access",
                "<h1>Sign in with</h1><a href='/cdn-cgi/access/sso/oidc/1?kid=aud'>Azure AD</a>",
            ),
            _ => page(
                "Error ・ Cloudflare Access",
                "<h1>Something went wrong</h1>",
            ),
        }
    }

    /// The login: one page that turns from the user name to the password by
    /// itself, then the number, then "Stay signed in?".
    fn login(&mut self, r: &Seen) -> Response {
        const HEAD: &str = "Sign in to your account";
        let form = query(&r.body);
        let flow = |f: &HashMap<String, String>| f["flow"].parse::<usize>().unwrap();
        let known =
            cookie(&r.cookie, "ESTSAUTHPERSISTENT").is_some_and(|c| self.sessions.contains(&c));
        match (r.method.as_str(), r.path.as_str()) {
            ("GET", "/tenant/oauth2/v2.0/authorize") => {
                let q = query(&r.query);
                let id = self.flows.len();
                self.flows.push(Flow {
                    back: q["redirect_uri"].clone(),
                    state: q["state"].clone(),
                    number: String::new(),
                    approved: false,
                });
                let silent = q.get("prompt").is_some_and(|p| p == "none");
                match (known, self.wants_2fa) {
                    (true, false) => self.answer(id, ("code", "c")),
                    (false, _) if silent => self.answer(id, ("error", "login_required")),
                    (true, true) if silent => self.answer(id, ("error", "interaction_required")),
                    (true, true) => self.ask(id),
                    (false, _) => page(HEAD, &LOGIN_PAGE.replace("FLOW", &id.to_string())),
                }
            }
            ("POST", "/common/GetCredentialType") => axum::Json(json!({"known": r.body == USER})).into_response(),
            ("POST", "/common/login") if form["login"] == USER && form["passwd"] == PASSWORD => {
                self.ask(flow(&form))
            }
            ("POST", "/common/login") => page(HEAD, "<div id=passwordError>Your account or password is incorrect.</div>"),
            ("POST", "/common/SAS/EndAuth") => {
                axum::Json(json!({"done": self.flows[flow(&form)].approved})).into_response()
            }
            ("POST", "/common/SAS/ProcessAuth") if self.flows[flow(&form)].approved => page(
                HEAD,
                &format!(
                    "<form action=/kmsi method=post><div>Stay signed in?</div><div id=KmsiDescription>Do this to reduce the number of times you are asked to sign in.</div>
                     <input type=hidden name=flow value={}><input type=checkbox id=KmsiCheckboxField name=DontShowAgain>
                     <input type=button id=idBtn_Back value=No><input type=submit id=idSIButton9 value=Yes></form>",
                    flow(&form)
                ),
            ),
            ("POST", "/kmsi") if self.flows[flow(&form)].approved => {
                self.made += 1;
                let session = format!("ests-session-{}", self.made);
                self.sessions = vec![session.clone()];
                self.wants_2fa = false;
                let mut out = self.answer(flow(&form), ("code", "c"));
                let c = format!("ESTSAUTHPERSISTENT={session}; Path=/; Secure; HttpOnly; SameSite=None; Max-Age=7776000");
                out.headers_mut().append(header::SET_COOKIE, c.parse().unwrap());
                out
            }
            _ => StatusCode::NOT_FOUND.into_response(),
        }
    }

    fn answer(&self, flow: usize, what: (&str, &str)) -> Response {
        let f = &self.flows[flow];
        to(&format!(
            "{}?{}",
            f.back,
            encoded(&[what, ("state", &f.state)])
        ))
    }

    /// Send a request to the person's phone and show its number.
    fn ask(&mut self, flow: usize) -> Response {
        let number = (31 + 26 * self.pushes().len() % 60).to_string();
        self.flows[flow].number = number.clone();
        let body = PUSH_PAGE
            .replace("NUMBER", &number)
            .replace("FLOW", &flow.to_string());
        page("Sign in to your account", &body)
    }

    // What the test asks afterwards.

    /// The numbers the phone was asked for.
    fn pushes(&self) -> Vec<String> {
        let asked = self.flows.iter().map(|f| f.number.clone());
        asked.filter(|n| !n.is_empty()).collect()
    }
    fn requests(&self, path: &str) -> Vec<&Seen> {
        self.seen.iter().filter(|r| r.path == path).collect()
    }
}

const LOGIN_PAGE: &str = r#"<form id=f action=/common/login method=post>
<input type=hidden name=flow value=FLOW>
<div id=who><input type=email name=loginfmt id=i0116 aria-label=Email></div>
<input name=passwd type=password id=i0118 tabindex=-1 aria-hidden=true style="position:fixed;bottom:0;right:0;height:0;width:0;border:0;padding:0;opacity:0">
<input type=hidden name=login>
<input type=submit id=idSIButton9 value=Next></form>
<script>
let asked = false;
f.addEventListener('submit', async (e) => {
  if (asked) return;
  e.preventDefault();
  const name = i0116.value;
  const r = await (await fetch('/common/GetCredentialType', { method: 'POST', body: name })).json();
  if (!r.known) return;
  asked = true;
  f.login.value = name;
  who.textContent = name;
  for (const a of ['tabindex', 'aria-hidden', 'style']) i0118.removeAttribute(a);
  idSIButton9.value = 'Sign in';
});
</script>"#;

const PUSH_PAGE: &str = r#"<div id=idDiv_SAOTCAS_Title>Approve sign in request</div>
<div id=idRichContext_DisplaySign>NUMBER</div>
<div id=idDiv_SAOTCAS_Description>Open your Authenticator app, and enter the number shown to sign in.</div>
<form id=g action=/common/SAS/ProcessAuth method=post><input type=hidden name=flow value=FLOW></form>
<script>
setInterval(async () => {
  const r = await (await fetch('/common/SAS/EndAuth', { method: 'POST', body: 'flow=FLOW' })).json();
  if (r.done) g.submit();
}, 300);
</script>"#;

/// Serve the world over https with a certificate authority of its own. Gives the
/// port, the authority (DER) and the hash of the server's public key.
fn serve(world: World) -> (u16, Vec<u8>, String) {
    use chrono::Datelike;
    let day = |days: i64| {
        let d = chrono::Utc::now() + chrono::Duration::days(days);
        rcgen::date_time_ymd(d.year(), d.month() as u8, d.day() as u8)
    };
    let params = |names: &[&str]| {
        let names: Vec<String> = names.iter().map(|n| n.to_string()).collect();
        let mut p = rcgen::CertificateParams::new(names).unwrap();
        (p.not_before, p.not_after) = (day(-2), day(90));
        p
    };
    let ca_key = rcgen::KeyPair::generate().unwrap();
    let mut ca = params(&[]);
    ca.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    ca.key_usages = vec![rcgen::KeyUsagePurpose::KeyCertSign];
    let ca_der = ca.self_signed(&ca_key).unwrap().der().to_vec();
    let key = rcgen::KeyPair::generate().unwrap();
    let mut leaf = params(&[JENKINS, TEAM, LOGIN]);
    leaf.distinguished_name
        .push(rcgen::DnType::CommonName, JENKINS);
    leaf.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ServerAuth];
    let issuer = rcgen::Issuer::new(ca, ca_key);
    let cert = leaf.signed_by(&key, &issuer).unwrap();
    let (_, x509) = x509_parser::parse_x509_certificate(cert.der()).unwrap();
    let pin = STANDARD.encode(Sha256::digest(x509.public_key().raw));
    let mut tls =
        rustls::ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![cert.der().clone()],
                rustls::pki_types::PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
            )
            .unwrap();
    tls.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let app = axum::Router::new().fallback(outside).with_state(world);
    let tls = axum_server::tls_rustls::RustlsConfig::from_config(Arc::new(tls));
    let server = axum_server::from_tcp_rustls(listener, tls).unwrap();
    tokio::spawn(server.serve(app.into_make_service()));
    (port, ca_der, pin)
}

/// When the test fails: the requests that reached the outside.
struct OnFailure(World);

impl Drop for OnFailure {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            return;
        }
        let w = self.0.lock().unwrap_or_else(|p| p.into_inner());
        for r in &w.seen {
            eprintln!("{} {} {}?{}", r.host, r.method, r.path, r.query);
        }
    }
}

// -- The daemon ------------------------------------------------------------------

struct Daemon {
    child: Child,
    env: Vec<(String, String)>,
    api: String,
    token: String,
    http: reqwest::Client,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        self.stop();
        if std::thread::panicking() {
            let data = self.env.iter().find(|(k, _)| k == "OTTO_DATA_DIR");
            let mut files = Vec::new();
            written(Path::new(&data.unwrap().1), &mut files);
            for (path, text) in files {
                if path.to_string_lossy().contains("/logs/") {
                    let text = String::from_utf8_lossy(&text).into_owned();
                    let lines: Vec<_> = text.lines().collect();
                    let last = lines.len().saturating_sub(60);
                    eprintln!("== {}\n{}", path.display(), lines[last..].join("\n"));
                }
            }
        }
    }
}

impl Daemon {
    fn spawn(env: &[(String, String)]) -> Child {
        // Nothing of this shell gets in: no token, no proxy, no agent.
        Command::new(env!("CARGO_BIN_EXE_ottod"))
            .env_clear()
            .envs(env.iter().cloned())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    }

    async fn boot(env: Vec<(String, String)>, port: u16) -> Self {
        let mut d = Self {
            child: Self::spawn(&env),
            env,
            api: format!("http://127.0.0.1:{port}/api/v1"),
            token: String::new(),
            http: reqwest::Client::builder().no_proxy().build().unwrap(),
        };
        d.healthy().await;
        let body = json!({"password": "root password 1", "display_name": "Person"});
        let (s, v) = d.call(Method::POST, "/onboarding/root", Some(body)).await;
        assert!(s < 300, "{s} {v}");
        d.token = v["token"].as_str().unwrap().to_string();
        d
    }

    async fn healthy(&mut self) {
        let started = Instant::now();
        loop {
            let up = self.http.get(format!("{}/health", self.api)).send().await;
            if up.is_ok_and(|r| r.status().is_success()) {
                return;
            }
            assert!(self.child.try_wait().unwrap().is_none(), "the daemon ended");
            assert!(started.elapsed() < Duration::from_secs(90), "no daemon");
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    fn stop(&mut self) {
        // SAFETY: a signal to the child this struct started and still holds.
        unsafe { libc::kill(self.child.id() as i32, libc::SIGTERM) };
        for _ in 0..150 {
            if self.child.try_wait().unwrap().is_some() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    /// What was only in memory is gone, as after an update of Otto.
    async fn restart(&mut self) {
        self.stop();
        self.child = Self::spawn(&self.env);
        self.healthy().await;
    }

    async fn call(&self, method: Method, path: &str, body: Option<Value>) -> (u16, Value) {
        let mut req = self.http.request(method, format!("{}{path}", self.api));
        if !self.token.is_empty() {
            req = req.bearer_auth(&self.token);
        }
        if let Some(b) = body {
            req = req.json(&b);
        }
        let resp = req.send().await.unwrap();
        let status = resp.status().as_u16();
        let text = resp.text().await.unwrap();
        (
            status,
            serde_json::from_str(&text).unwrap_or(Value::String(text)),
        )
    }

    async fn ok(&self, method: Method, path: &str, body: Option<Value>) -> Value {
        let (s, v) = self.call(method.clone(), path, body).await;
        assert!(s < 300, "{method} {path}: {s} {v}");
        v
    }

    async fn until(&self, signin: &str, state: &str) -> Value {
        let started = Instant::now();
        loop {
            let v = self.ok(Method::GET, signin, None).await;
            if v["state"] == state {
                return v;
            }
            let over = ["failed", "needs_you"].iter().any(|s| v["state"] == *s);
            assert!(
                !over && started.elapsed() < Duration::from_secs(60),
                "not {state}: {v}"
            );
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
}

fn write(path: &Path, text: &str, mode: u32) -> String {
    std::fs::write(path, text).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    path.to_string_lossy().into_owned()
}

fn free_port() -> u16 {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port()
}

/// The environment of a daemon that knows only this folder and this server.
fn stage(
    dir: &Path,
    chrome: &str,
    https: u16,
    ca: &[u8],
    pin: &str,
    port: u16,
) -> Vec<(String, String)> {
    let at = |p: &str| dir.join(p).to_string_lossy().into_owned();
    for d in ["data", "home", "bin", "work"] {
        std::fs::create_dir(dir.join(d)).unwrap();
    }
    std::fs::write(dir.join("ca.der"), ca).unwrap();
    let source = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/signin_chromium/net.c");
    let built = Command::new("cc")
        .args([
            "-dynamiclib",
            "-Wall",
            "-Werror",
            "-framework",
            "Security",
            "-framework",
            "CoreFoundation",
            "-o",
        ])
        .args([dir.join("net.dylib"), source])
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    // Chromium believes this one key. It keeps the daemon's own arguments: every
    // connection goes through the daemon's guard.
    let browser = write(
        &dir.join("chromium"),
        &format!("#!/bin/bash\nunset DYLD_INSERT_LIBRARIES\nexec '{chrome}' --ignore-certificate-errors-spki-list='{pin}' \"$@\"\n"),
        0o755,
    );
    let tmp = std::env::var("TMPDIR").unwrap_or("/tmp".into());
    [
        ("HOME", at("home")),
        (
            "PATH",
            format!("{}:/usr/bin:/bin:/usr/sbin:/sbin", at("bin")),
        ),
        ("TMPDIR", tmp),
        ("RUST_LOG", "info".into()),
        ("OTTO_DATA_DIR", at("data")),
        ("OTTO_PORT", port.to_string()),
        ("OTTO_SECRETS", "file".into()),
        ("OTTO_SECRETS_ALLOW_PLAINTEXT", "1".into()),
        ("OTTO_CHROME_BIN", browser),
        ("OTTO_E2E", "1".into()),
        ("OTTO_SELF_IMPROVE", "0".into()),
        ("OTTO_CLI_UPDATE", "0".into()),
        ("OTTO_TAILSCALE_CLI", at("none")),
        ("OTTO_CLOUDFLARED_CLI", at("none")),
        ("CLAUDE_BIN", at("none")),
        ("OTTO_PLUGINS_HOME", at("plugins")),
        ("OTTO_SCRATCHES_HOME", at("scratches")),
        ("OTTO_CONTEXT_ROOT", at("context")),
        ("OTTO_IDE_BUILD_CACHE_DIR", at("ide")),
        ("DYLD_INSERT_LIBRARIES", at("net.dylib")),
        ("OTTO_E2E_NAMES", format!("{JENKINS},{TEAM},{LOGIN}")),
        ("OTTO_E2E_HTTPS_PORT", https.to_string()),
        ("OTTO_E2E_CA", at("ca.der")),
    ]
    .map(|(k, v)| (k.to_string(), v))
    .to_vec()
}

/// Every text file the daemon wrote, but for the secret store (a file here, the
/// Keychain in the product).
fn written(dir: &Path, out: &mut Vec<(PathBuf, Vec<u8>)>) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let path = e.path();
        if path.is_dir() {
            written(&path, out);
        } else if !path.to_string_lossy().contains("secret") {
            if let Ok(bytes) = std::fs::read(&path) {
                out.push((path, bytes));
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires OTTO_TEST_CHROME_BIN with a full Chromium-family browser"]
async fn a_whole_sign_in_its_silent_renewal_and_one_that_needs_the_person() {
    let chrome = std::env::var("OTTO_TEST_CHROME_BIN").expect("OTTO_TEST_CHROME_BIN");
    let world = World::default();
    let _told = OnFailure(world.clone());
    world.lock().unwrap().pass_lasts = 25;
    let (https, ca, pin) = serve(world.clone());
    let dir = tempfile::tempdir().unwrap();
    let port = free_port();
    let env = stage(dir.path(), &chrome, https, &ca, &pin, port);
    let mut d = Daemon::boot(env, port).await;
    let started = Instant::now();
    let say = |what: &str| println!("{:5.1} s  {what}", started.elapsed().as_secs_f32());
    let (get, post, put) = (Method::GET, Method::POST, Method::PUT);

    // What the person sets up.
    let work = dir.path().join("work").to_string_lossy().into_owned();
    let ws = d
        .ok(
            post.clone(),
            "/workspaces",
            Some(json!({"name": "W", "root_path": work})),
        )
        .await;
    let ws = ws["id"].as_str().unwrap();
    let body = json!({"domain": LOGIN, "username": USER, "password": PASSWORD});
    let path = format!("/workspaces/{ws}/browser/credentials");
    let credential = d.ok(post.clone(), &path, Some(body)).await;
    let body = json!({
        "name": "Company", "url": format!("https://{JENKINS}/"),
        "credential_id": credential["id"], "hosts": [LOGIN],
    });
    let made = d.ok(post.clone(), "/signins", Some(body)).await;
    let signin = format!("/signins/{}", made["id"].as_str().unwrap());
    let body = json!({"name": "CI", "url": format!("https://{JENKINS}"), "username": "ci", "token": "jenkins-token"});
    let ci = d.ok(post.clone(), "/jenkins/controllers", Some(body)).await;
    let ci = ci["id"].as_str().unwrap();
    let test = format!("/jenkins/controllers/{ci}/test");
    let jobs = format!("/jenkins/controllers/{ci}/jobs?depth=1");

    // Without a sign-in: the gate, not Jenkins.
    let v = d.ok(post.clone(), &test, None).await;
    assert_eq!(
        (&v["ok"], &v["problem"]),
        (&json!(false), &json!("gated")),
        "{v}"
    );
    let path = format!("/signins/bindings/jenkins/{ci}");
    d.ok(put, &path, Some(json!({"signin_id": made["id"]})))
        .await;
    let v = d.ok(post.clone(), &test, None).await;
    assert_eq!(v["problem"], "signed_out", "{v}");
    say("set up; Jenkins says signed out");

    // The person signs in and approves the number on their phone.
    let approve = |number: &Value| {
        let mut w = world.lock().unwrap();
        let flow = w.flows.iter_mut().rfind(|f| !f.number.is_empty()).unwrap();
        assert_eq!(*number, flow.number.as_str(), "the number Otto shows");
        flow.approved = true;
    };
    // Pressed, cancelled while the browser starts, and pressed again: the late
    // page of the first run must not get in the way of the second.
    let start = format!("{signin}/start");
    d.ok(post.clone(), &start, Some(json!({}))).await;
    let v = d.ok(post.clone(), &format!("{signin}/cancel"), None).await;
    assert_eq!(v["state"], "signed_out", "{v}");
    d.ok(post.clone(), &start, Some(json!({}))).await;
    let v = d.until(&signin, "waiting_2fa").await;
    assert_eq!(
        (&v["two_factor"]["kind"], &v["at_host"]),
        (&json!("number"), &json!(LOGIN)),
        "{v}"
    );
    say(&format!(
        "waits for the phone, number {}",
        v["two_factor"]["number"]
    ));
    approve(&v["two_factor"]["number"]);
    let v = d.until(&signin, "signed_in").await;
    let ends = v["expires_at"].as_str().unwrap().to_string();
    say("signed in");
    let read = || async {
        let (s, v) = d.call(get.clone(), &jobs, None).await;
        assert_eq!((s, &v[0]["name"]), (200, &json!("nightly")), "{v}");
    };
    read().await;
    say("Jenkins read through the gate");
    {
        let w = world.lock().unwrap();
        assert_eq!(w.pushes().len(), 1);
        assert_eq!(w.requests("/common/login").len(), 1, "one password attempt");
        // The password went to the login, once, and nowhere else.
        let has =
            |r: &&Seen| query(&r.body).values().any(|v| v == PASSWORD) || r.query.contains("horse");
        let with: Vec<_> = w
            .seen
            .iter()
            .filter(has)
            .map(|r| (&*r.host, &*r.path))
            .collect();
        assert_eq!(with, [(LOGIN, "/common/login")]);
    }

    // The Access cookie runs out: the next read renews it, and nobody is asked.
    let ends = chrono::DateTime::parse_from_rfc3339(&ends).unwrap();
    let left = ends
        .signed_duration_since(chrono::Utc::now())
        .num_milliseconds();
    tokio::time::sleep(Duration::from_millis(left.max(0) as u64 + 1500)).await;
    world.lock().unwrap().pass_lasts = 24 * 3600;
    let silent_answers = |n: usize| {
        let w = world.lock().unwrap();
        let asked = w.requests("/tenant/oauth2/v2.0/authorize");
        assert_eq!(asked.len(), n);
        let q = query(&asked[n - 1].query);
        assert_eq!((&*q["prompt"], &*q["login_hint"]), ("none", USER));
        assert_eq!(w.pushes().len(), 1, "no request on the phone");
        assert_eq!(w.requests("/common/login").len(), 1, "no password");
    };
    read().await;
    say("the cookie ran out; renewed in silence, read again");
    silent_answers(2);
    assert_eq!(d.ok(get.clone(), &signin, None).await["state"], "signed_in");

    // The same after a restart, for a pass the gate no longer takes.
    d.restart().await;
    let read = || async {
        let (s, v) = d.call(get.clone(), &jobs, None).await;
        assert_eq!((s, &v[0]["name"]), (200, &json!("nightly")), "{v}");
    };
    read().await;
    say("restarted; still signed in");
    silent_answers(2);
    world.lock().unwrap().passes.clear();
    // The test asks Jenkins itself, never a list Otto kept.
    let v = d.ok(post.clone(), &test, None).await;
    assert_eq!(
        (&v["ok"], &v["version"]),
        (&json!(true), &json!("2.504.1")),
        "{v}"
    );
    say("the pass was taken back; renewed in silence, read again");
    silent_answers(3);

    // Now the provider wants the second factor. Otto stops and says so.
    d.restart().await;
    {
        let mut w = world.lock().unwrap();
        w.passes.clear();
        w.wants_2fa = true;
    }
    let v = d.ok(post.clone(), &test, None).await;
    assert_eq!(v["problem"], "signed_out", "{v}");
    silent_answers(4);
    let v = d.ok(get.clone(), &signin, None).await;
    assert_eq!(
        (&v["state"], &v["reason"]),
        (&json!("signed_out"), &json!("renewal_needs_you"))
    );
    let notices = d.ok(get.clone(), "/notifications", None).await.to_string();
    assert!(notices.contains("Sign in to “Company” again"), "{notices}");
    let (_, v) = d.call(get.clone(), &jobs, None).await;
    assert_eq!(v["code"], "signed_out", "{v}");
    silent_answers(4);
    say("the provider wants the phone: stopped, notified, nothing sent, not tried again");

    // The person signs in again: only the second factor, no password.
    d.ok(post.clone(), &start, Some(json!({}))).await;
    let v = d.until(&signin, "waiting_2fa").await;
    approve(&v["two_factor"]["number"]);
    d.until(&signin, "signed_in").await;
    let (s, v) = d.call(get.clone(), &jobs, None).await;
    assert_eq!((s, &v[0]["name"]), (200, &json!("nightly")), "{v}");
    say("asked again, approved, read again");

    // Signed out: the cookies are gone, also from the secret store.
    let kept = || std::fs::read_to_string(dir.path().join("data/secrets.json")).unwrap();
    assert!(kept().contains("CF_Authorization"));
    d.ok(post.clone(), &format!("{signin}/sign-out"), None)
        .await;
    assert!(!kept().contains("CF_Authorization"));
    let v = d.ok(post.clone(), &test, None).await;
    assert_eq!(v["problem"], "signed_out", "{v}");
    say("signed out, cookies deleted");

    // Nothing secret in what the daemon wrote or says.
    let mut secrets: Vec<String> = vec![PASSWORD.into()];
    {
        let w = world.lock().unwrap();
        assert_eq!(w.pushes().len(), 2);
        assert_eq!(w.requests("/common/login").len(), 1);
        for name in ["CF_Authorization", "ESTSAUTHPERSISTENT"] {
            secrets.extend(w.seen.iter().filter_map(|r| cookie(&r.cookie, name)));
        }
        // The gate's cookie went to Jenkins' host only.
        let elsewhere = w.seen.iter().filter(|r| r.host != JENKINS);
        assert!(elsewhere.clone().count() > 0);
        assert!(elsewhere
            .clone()
            .all(|r| cookie(&r.cookie, "CF_Authorization").is_none()));
    }
    let said = [
        d.ok(get.clone(), "/signins", None).await,
        d.ok(get, "/audit-log?limit=200", None).await,
    ]
    .map(|v| v.to_string());
    assert!(said[1].contains("signin.renewal_stopped"), "{}", said[1]);
    d.stop();
    let mut files = Vec::new();
    written(&dir.path().join("data"), &mut files);
    assert!(files
        .iter()
        .any(|(p, _)| p.to_string_lossy().ends_with(".db")));
    assert!(files
        .iter()
        .any(|(p, _)| p.to_string_lossy().contains("log")));
    for secret in &secrets {
        assert!(said.iter().all(|s| !s.contains(secret)));
        for (path, bytes) in &files {
            let found = bytes.windows(secret.len()).any(|w| w == secret.as_bytes());
            assert!(!found, "a secret in {}", path.display());
        }
    }
    say("no password or cookie in the database, the logs or the API");
}
