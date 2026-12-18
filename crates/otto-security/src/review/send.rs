//! The one path every request to a security-review target takes — the
//! agents' `otto.security_request` and the daemon's own checks alike
//! (docs/design/security-review-flow.md §a, §b): scope, methods, budget,
//! the per-target limiter, a fresh resolve that must stay inside the
//! confirmed addresses (and is dialled pinned), credential injection with one
//! re-login on 401, redaction and the request log.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use otto_core::secrets::SecretStore;
use otto_core::{Error, Result};
use otto_state::DbPool;
use reqwest::header::{HeaderMap, CONTENT_TYPE, SET_COOKIE};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::Semaphore;
use tokio::time::Instant;

use super::log::{self, RequestRecord, EXCERPT_BYTES};
use super::profiles::{self, Kind, LastLogin, Secret, SecurityProfile, Source};
use super::redact::Redactor;
use super::targets::{self, Confirmation, SecurityTarget};
use crate::store::now;

/// Every request carries the run id here, so the owner's logs and WAF can
/// tell review traffic apart.
pub const REVIEW_HEADER: &str = "x-otto-security-review";
/// The redacted body an agent gets back.
pub const BODY_BYTES: usize = 32 * 1024;
const READ_CAP: usize = 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(30);
const STOP_AFTER_ERRORS: u32 = 10;
const RELOGINS: usize = 3;
const RELOGIN_WINDOW: Duration = Duration::from_secs(600);
const BACKOFF: Duration = Duration::from_secs(60);

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SendRequest {
    pub run_id: String,
    /// The session (thread) asking, or the daemon job.
    pub caller: String,
    pub target_id: String,
    /// A profile name on that target; `None` sends no credential.
    #[serde(default)]
    pub profile: Option<String>,
    pub method: String,
    /// A path on the target (with an optional query), never a URL.
    pub path: String,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    /// A string is sent as is; any other JSON value as `application/json`.
    #[serde(default)]
    pub body: Option<Value>,
    #[serde(default)]
    pub note: Option<String>,
}

/// What the caller sees: redacted headers and body.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SendOutcome {
    pub request_id: String,
    pub status: u16,
    pub headers: BTreeMap<String, String>,
    pub body: String,
    pub truncated: bool,
    pub elapsed_ms: u64,
}

/// "Test login": where the token was and what it looks like — never its value.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct LoginTest {
    pub ok: bool,
    pub detail: String,
    pub status: Option<u16>,
    pub token_found_in: Option<String>,
    /// `jwt` or `opaque`.
    pub token_kind: Option<String>,
    pub length: usize,
    pub jwt: Option<JwtInfo>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct JwtInfo {
    pub alg: String,
    pub exp: Option<i64>,
    pub claims_keys: Vec<String>,
}

/// Paces one target: requests start at most `rate` per second, whoever sends
/// them. Three 429/503 answers in a row halve the rate and pause a minute.
pub(crate) struct Limiter {
    state: Mutex<(Duration, Instant, u32)>,
}

impl Limiter {
    pub(crate) fn new(rate_rps: f64) -> Self {
        let interval = Duration::from_secs_f64(1.0 / rate_rps.max(0.01));
        Self {
            state: Mutex::new((interval, Instant::now(), 0)),
        }
    }

    /// Waits for this caller's slot.
    pub(crate) async fn wait(&self) {
        let slot = {
            let mut s = self.state.lock().unwrap();
            let slot = s.1.max(Instant::now());
            s.1 = slot + s.0;
            slot
        };
        tokio::time::sleep_until(slot).await;
    }

    fn observe(&self, status: u16) {
        let mut s = self.state.lock().unwrap();
        if !matches!(status, 429 | 503) {
            s.2 = 0;
            return;
        }
        s.2 += 1;
        if s.2 >= 3 {
            s.0 *= 2;
            s.1 = s.1.max(Instant::now()) + BACKOFF;
            s.2 = 0;
        }
    }
}

struct Gate {
    version: String,
    limiter: Limiter,
    slots: Semaphore,
    errors: AtomicU32,
    stopped: Mutex<Option<String>>,
}

#[derive(Default)]
struct Session {
    version: String,
    token: Option<String>,
    expires: Option<i64>,
    /// Set by a failed login; cleared only by a person (edit or Test login).
    failed: Option<String>,
    relogins: VecDeque<Instant>,
}

struct Cred {
    header: String,
    value: String,
    token: String,
}

struct Raw {
    status: u16,
    headers: HeaderMap,
    body: Vec<u8>,
}

type PinnedClientKey = (String, String, Vec<SocketAddr>);

/// One per daemon: holds the in-memory sessions (tokens never leave memory),
/// limiters and run budgets.
pub struct SecurityClient {
    pub(crate) pool: DbPool,
    secrets: Arc<dyn SecretStore>,
    data_dir: PathBuf,
    gates: Mutex<HashMap<String, Arc<Gate>>>,
    sessions: Mutex<HashMap<String, Arc<tokio::sync::Mutex<Session>>>>,
    http_clients: Mutex<HashMap<PinnedClientKey, reqwest::Client>>,
    spent: Mutex<HashMap<(String, String), u32>>,
    log: tokio::sync::Mutex<()>,
}

impl SecurityClient {
    pub fn new(pool: DbPool, secrets: Arc<dyn SecretStore>, data_dir: PathBuf) -> Self {
        Self {
            pool,
            secrets,
            data_dir,
            gates: Mutex::default(),
            sessions: Mutex::default(),
            http_clients: Mutex::default(),
            spent: Mutex::default(),
            log: tokio::sync::Mutex::default(),
        }
    }

    fn pinned_client(
        &self,
        target_id: &str,
        host: &str,
        addrs: &[SocketAddr],
    ) -> Result<reqwest::Client> {
        let mut sorted = addrs.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        let key = (target_id.to_owned(), host.to_owned(), sorted);
        if let Some(cached) = self.http_clients.lock().unwrap().get(&key).cloned() {
            return Ok(cached);
        }
        let mut builder = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .timeout(TIMEOUT);
        if host.parse::<IpAddr>().is_err() {
            builder = builder.resolve_to_addrs(host, &key.2);
        }
        let client = builder
            .build()
            .map_err(|e| Error::Internal(e.to_string()))?;
        let mut cache = self.http_clients.lock().unwrap();
        if cache.len() >= 32 {
            cache.clear();
        }
        cache.insert(key, client.clone());
        Ok(client)
    }

    /// Sends one request through the target's scope and returns it redacted.
    pub async fn send(&self, req: SendRequest) -> Result<SendOutcome> {
        self.send_tampered(req, None).await
    }

    /// [`Self::send`], with the profile's token altered by `tamper` (D8 and
    /// `tamper_token` cases). A tampered request never triggers a re-login.
    pub async fn send_tampered(
        &self,
        req: SendRequest,
        tamper: Option<Tamper>,
    ) -> Result<SendOutcome> {
        log::check_run_id(&req.run_id)?;
        let target = self.target(&req.target_id).await?;
        let conf = target.live_confirmation()?.clone();
        let name = &target.spec.name;
        let method = req.method.trim().to_ascii_uppercase();
        if !target.spec.method_allowed(&method) {
            return Err(Error::Forbidden(format!(
                "{method} is not allowed on target {name}."
            )));
        }
        let url = target.spec.scoped_url(&req.path, true)?;
        // A profile's logout path would end its session (and burn re-logins).
        let logouts: Vec<String> = (profiles::list(&self.pool, &target.id).await?.into_iter())
            .flat_map(|p| p.spec.logout_paths)
            .collect();
        if targets::matches_any(&logouts, url.path()) {
            return Err(Error::Forbidden(format!(
                "{} is a logout path of a profile on target {name}.",
                url.path()
            )));
        }
        let profile = match &req.profile {
            Some(p) => Some(
                profiles::by_name(&self.pool, &target.id, p)
                    .await?
                    .ok_or_else(|| Error::NotFound(format!("profile {p} on target {name}")))?,
            ),
            None => None,
        };
        let inject = profile.as_ref().map(|p| p.spec.inject.header_name());
        for header in req.headers.keys() {
            let lower = header.to_ascii_lowercase();
            // Credentials, and headers that re-route or re-frame the request
            // past the method rule, the excludes or the scope (and smuggling).
            if matches!(
                lower.as_str(),
                "authorization"
                    | "cookie"
                    | "host"
                    | REVIEW_HEADER
                    | "x-http-method-override"
                    | "x-http-method"
                    | "x-method-override"
                    | "x-original-url"
                    | "x-rewrite-url"
                    | "x-forwarded-host"
                    | "x-forwarded-prefix"
                    | "x-host"
                    | "forwarded"
                    | "transfer-encoding"
                    | "content-length"
                    | "connection"
                    | "te"
                    | "upgrade"
            ) || Some(&lower) == inject.as_ref()
            {
                return Err(Error::Forbidden(format!(
                    "Otto sets or refuses the {header} header."
                )));
            }
        }
        let (body, json) = match &req.body {
            None | Some(Value::Null) => (None, false),
            Some(Value::String(s)) => (Some(s.clone().into_bytes()), false),
            Some(v) => (Some(v.to_string().into_bytes()), true),
        };
        let content_type = (json
            && !req
                .headers
                .keys()
                .any(|h| h.eq_ignore_ascii_case("content-type")))
        .then_some("application/json");
        self.spend(&req.run_id, &target)?;
        let gate = self.gate(&target);
        let _slot = gate
            .slots
            .acquire()
            .await
            .map_err(|e| Error::Internal(e.to_string()))?;
        let started = Instant::now();
        let mut tokens = Vec::new();
        let mut cred = match &profile {
            Some(p) => Some(
                self.credential(&target, &conf, &gate, p, &req.run_id, None)
                    .await?,
            ),
            None => None,
        };
        if let (Some(t), Some(c), Some(p)) = (tamper, cred.as_mut(), &profile) {
            let forged = t.apply(&c.token).ok_or_else(|| {
                Error::Invalid(format!(
                    "The token of profile {} is not a JWT.",
                    p.spec.name
                ))
            })?;
            c.value = p.spec.inject.header_value(&forged);
        }
        let mut sent = self
            .dispatch(
                &target,
                &conf,
                &gate,
                &req.run_id,
                &method,
                &url,
                &req.headers,
                body.clone(),
                content_type,
                cred.as_ref(),
            )
            .await;
        if let (Ok(raw), Some(p), Some(old)) = (&sent, &profile, &cred) {
            if raw.status == 401 && p.spec.kind == Kind::Login && tamper.is_none() {
                let fresh = self
                    .credential(&target, &conf, &gate, p, &req.run_id, Some(&old.token))
                    .await?;
                sent = self
                    .dispatch(
                        &target,
                        &conf,
                        &gate,
                        &req.run_id,
                        &method,
                        &url,
                        &req.headers,
                        body.clone(),
                        content_type,
                        Some(&fresh),
                    )
                    .await;
                tokens.push(old.token.clone());
                cred = Some(fresh);
            }
        }
        tokens.extend(cred.map(|c| c.token));
        let redactor = self.redactor(&target, &tokens).await?;
        let elapsed_ms = started.elapsed().as_millis() as u64;
        let request_id = otto_core::new_id().to_string();
        let (outcome, record_status, error, response_bytes) = match sent {
            Ok(raw) => {
                let (body, truncated) = log::cut(&redactor.body(&raw.body), BODY_BYTES);
                let headers = redactor.headers(&raw.headers, inject.as_deref());
                let size = raw.body.len();
                let outcome = SendOutcome {
                    request_id: request_id.clone(),
                    status: raw.status,
                    headers,
                    body,
                    truncated,
                    elapsed_ms,
                };
                (Ok(outcome), Some(raw.status), None, size)
            }
            Err(e) => {
                let text = redactor.text(&e.to_string());
                (Err(e), None, Some(text), 0)
            }
        };
        tracing::debug!(target_name = %name, %method, status = ?record_status, elapsed_ms, "security review request");
        let record = RequestRecord {
            request_id,
            at: now(),
            caller: req.caller.clone(),
            target: name.clone(),
            profile: req.profile.clone(),
            method,
            path: url
                .query()
                .map_or(url.path().to_string(), |q| format!("{}?{q}", url.path())),
            status: record_status,
            error,
            request_bytes: body.as_ref().map_or(0, Vec::len),
            response_bytes,
            elapsed_ms,
            note: req.note.clone().unwrap_or_default(),
            excerpt: outcome
                .as_ref()
                .map(|o| log::cut(&o.body, EXCERPT_BYTES).0)
                .unwrap_or_default(),
        };
        {
            let _one_writer = self.log.lock().await;
            log::append(&self.data_dir, &req.run_id, &record).await?;
        }
        outcome
    }

    /// The profile's credential header (name, value) for an engine that cannot
    /// use [`Self::send`] (Nuclei's secret file, ZAP's environment). Logs in
    /// when needed; the value never goes into argv, a log or a report.
    pub(crate) async fn auth_header(
        &self,
        run_id: &str,
        target_id: &str,
        profile: &str,
    ) -> Result<(String, String)> {
        let target = self.target(target_id).await?;
        let conf = target.live_confirmation()?.clone();
        let p = profiles::by_name(&self.pool, &target.id, profile)
            .await?
            .ok_or_else(|| Error::NotFound(format!("profile {profile}")))?;
        let gate = self.gate(&target);
        let c = self
            .credential(&target, &conf, &gate, &p, run_id, None)
            .await?;
        Ok((c.header, c.value))
    }

    /// Requests left for `target_id` in `run_id`.
    pub async fn budget_left(&self, run_id: &str, target_id: &str) -> Result<u32> {
        let target = self.target(target_id).await?;
        let spent = self
            .spent
            .lock()
            .unwrap()
            .get(&(run_id.to_string(), target.id))
            .copied()
            .unwrap_or(0);
        Ok(target.spec.request_budget.saturating_sub(spent))
    }

    /// Logs in once with the profile (a person's "Test login"; it also clears
    /// a "login failed" stop) and describes the token without its value.
    pub async fn test_login(&self, profile_id: &str) -> Result<LoginTest> {
        let profile = profiles::get(&self.pool, profile_id)
            .await?
            .ok_or_else(|| Error::NotFound(format!("profile {profile_id}")))?;
        let target = self.target(&profile.target_id).await?;
        let conf = target.live_confirmation()?.clone();
        *self.session(&profile).lock().await = Session {
            version: profile.updated_at.clone(),
            ..Session::default()
        };
        let gate = self.gate(&target);
        let cred = self
            .credential(&target, &conf, &gate, &profile, "login-test", None)
            .await;
        let status = profiles::get(&self.pool, profile_id)
            .await?
            .and_then(|p| p.last_login)
            .and_then(|l| l.status);
        let found_in = match (profile.spec.kind, &profile.spec.login) {
            (Kind::Static, _) => "static".to_string(),
            (Kind::Login, Some(login)) => {
                format!("{:?} {}", login.extract.from, login.extract.name).to_lowercase()
            }
            (Kind::Login, None) => String::new(),
        };
        Ok(match cred {
            Ok(cred) => {
                let jwt = jwt_parts(&cred.token).map(|(header, claims)| JwtInfo {
                    alg: header["alg"].as_str().unwrap_or_default().to_string(),
                    exp: claims["exp"].as_i64(),
                    claims_keys: claims
                        .as_object()
                        .map(|o| o.keys().cloned().collect())
                        .unwrap_or_default(),
                });
                LoginTest {
                    ok: true,
                    detail: "Logged in.".into(),
                    status,
                    token_found_in: Some(found_in),
                    token_kind: Some(if jwt.is_some() { "jwt" } else { "opaque" }.into()),
                    length: cred.token.len(),
                    jwt,
                }
            }
            Err(e) => login_test_err(e, status),
        })
    }

    async fn target(&self, id: &str) -> Result<SecurityTarget> {
        targets::get(&self.pool, id)
            .await?
            .ok_or_else(|| Error::NotFound(format!("target {id}")))
    }

    fn spend(&self, run_id: &str, target: &SecurityTarget) -> Result<()> {
        let mut spent = self.spent.lock().unwrap();
        let used = spent
            .entry((run_id.to_string(), target.id.clone()))
            .or_default();
        if *used >= target.spec.request_budget {
            return Err(Error::Forbidden(format!(
                "The budget of {} requests to target {} in this run is spent.",
                target.spec.request_budget, target.spec.name
            )));
        }
        *used += 1;
        Ok(())
    }

    /// The target's gate; an edit or a new confirmation (a new `updated_at`)
    /// starts a fresh one.
    fn gate(&self, target: &SecurityTarget) -> Arc<Gate> {
        let mut gates = self.gates.lock().unwrap();
        let gate = gates
            .entry(target.id.clone())
            .or_insert_with(|| Arc::new(Gate::new(target)));
        if gate.version != target.updated_at {
            *gate = Arc::new(Gate::new(target));
        }
        gate.clone()
    }

    fn session(&self, profile: &SecurityProfile) -> Arc<tokio::sync::Mutex<Session>> {
        self.sessions
            .lock()
            .unwrap()
            .entry(profile.id.clone())
            .or_default()
            .clone()
    }

    /// Every credential of the target's profiles, plus `tokens` and the live
    /// session tokens, becomes a literal to redact.
    async fn redactor(&self, target: &SecurityTarget, tokens: &[String]) -> Result<Redactor> {
        let mut r = Redactor::default();
        for p in profiles::list(&self.pool, &target.id).await? {
            match profiles::load_secret(&self.secrets, &p).await {
                Ok(Secret::Login { password, .. }) => r.secret(&password, &p.spec.name),
                Ok(Secret::Static { value }) => r.secret(&value, &p.spec.name),
                Err(_) => {}
            }
            let session = self.sessions.lock().unwrap().get(&p.id).cloned();
            if let Some(session) = session {
                if let Some(token) = &session.lock().await.token {
                    r.secret(token, &p.spec.name);
                }
            }
        }
        for token in tokens {
            r.secret(token, "session");
        }
        Ok(r)
    }

    /// The profile's credential: a static value, the live session token, or a
    /// fresh login — single-flight per profile. `rejected` is the token a 401
    /// answered; another caller may already have replaced it.
    async fn credential(
        &self,
        target: &SecurityTarget,
        conf: &Confirmation,
        gate: &Gate,
        profile: &SecurityProfile,
        run_id: &str,
        rejected: Option<&str>,
    ) -> Result<Cred> {
        let inject = &profile.spec.inject;
        let make = |token: String| Cred {
            header: inject.header_name(),
            value: inject.header_value(&token),
            token,
        };
        let name = &profile.spec.name;
        let session = self.session(profile);
        let mut s = session.lock().await;
        if s.version != profile.updated_at {
            *s = Session {
                version: profile.updated_at.clone(),
                ..Session::default()
            };
        }
        if let Some(why) = &s.failed {
            return Err(Error::Conflict(why.clone()));
        }
        let (username, password) = match profiles::load_secret(&self.secrets, profile).await? {
            Secret::Static { value } => return Ok(make(value)),
            Secret::Login { username, password } => (username, password),
        };
        let live = s
            .expires
            .is_none_or(|exp| exp - 30 > chrono::Utc::now().timestamp());
        if let Some(token) = &s.token {
            if live && rejected.is_none_or(|r| r != token) {
                return Ok(make(token.clone()));
            }
            let at = Instant::now();
            s.relogins
                .retain(|t| at.duration_since(*t) < RELOGIN_WINDOW);
            if s.relogins.len() >= RELOGINS {
                return Err(Error::Conflict(format!(
                    "Profile {name} needed {RELOGINS} re-logins in 10 minutes; check its session settings."
                )));
            }
            s.relogins.push_back(at);
        }
        let outcome = self
            .login(target, conf, gate, profile, run_id, &username, &password)
            .await;
        let (status, result) = match outcome {
            Ok((status, token)) => (Some(status), Ok(token)),
            Err((status, why)) => (status, Err(why)),
        };
        let last = LastLogin {
            at: now(),
            ok: result.is_ok(),
            status,
            detail: result.as_ref().err().cloned().unwrap_or_default(),
        };
        profiles::record_login(&self.pool, &profile.id, &last).await?;
        match result {
            Ok(token) => {
                s.expires = jwt_parts(&token).and_then(|(_, claims)| claims["exp"].as_i64());
                s.token = Some(token.clone());
                Ok(make(token))
            }
            Err(why) => {
                let msg = format!("Login failed for {name} — fix the profile ({why}).");
                s.token = None;
                s.failed = Some(msg.clone());
                Err(Error::Conflict(msg))
            }
        }
    }

    /// The person's login request, sent through the target's scope (the
    /// method opt-in and excludes do not apply to it). The error is the status
    /// and a value-free reason.
    #[allow(clippy::too_many_arguments)]
    async fn login(
        &self,
        target: &SecurityTarget,
        conf: &Confirmation,
        gate: &Gate,
        profile: &SecurityProfile,
        run_id: &str,
        username: &str,
        password: &str,
    ) -> std::result::Result<(u16, String), (Option<u16>, String)> {
        let login = profile
            .spec
            .login
            .as_ref()
            .ok_or((None, "no login request".to_string()))?;
        let path_enc = |v: &str| {
            percent_encoding::utf8_percent_encode(v, percent_encoding::NON_ALPHANUMERIC).to_string()
        };
        let vars: Vec<(&str, &str)> = login
            .vars
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        let url = target
            .spec
            .scoped_url(&substitute(&login.path, &vars, path_enc), false)
            .map_err(|e| (None, e.to_string()))?;
        let form = login.content_type.contains("x-www-form-urlencoded");
        let body_enc = |v: &str| {
            if form {
                path_enc(v)
            } else {
                serde_json::to_string(v)
                    .unwrap_or_default()
                    .trim_matches('"')
                    .to_string()
            }
        };
        let mut all = vars.clone();
        all.extend([("username", username), ("password", password)]);
        let body = substitute(&login.body_template, &all, body_enc);
        let raw = self
            .dispatch(
                target,
                conf,
                gate,
                run_id,
                &login.method,
                &url,
                &BTreeMap::new(),
                Some(body.into_bytes()),
                Some(&login.content_type),
                None,
            )
            .await
            .map_err(|e| (None, e.to_string()))?;
        if !(200..300).contains(&raw.status) {
            return Err((
                Some(raw.status),
                format!("the login request answered {}", raw.status),
            ));
        }
        let name = login.extract.name.trim();
        let token = match login.extract.from {
            Source::Json => serde_json::from_slice::<Value>(&raw.body)
                .ok()
                .and_then(|json| {
                    let pointer: String = name
                        .trim_start_matches('$')
                        .split('.')
                        .filter(|s| !s.is_empty())
                        .map(|s| format!("/{s}"))
                        .collect();
                    json.pointer(&pointer)
                        .and_then(Value::as_str)
                        .map(str::to_string)
                }),
            Source::Header => raw
                .headers
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(str::to_string),
            Source::Cookie => raw.headers.get_all(SET_COOKIE).iter().find_map(|v| {
                let (k, rest) = v.to_str().ok()?.split_once('=')?;
                (k.trim() == name).then(|| rest.split(';').next().unwrap_or_default().to_string())
            }),
        };
        match token.filter(|t| !t.is_empty()) {
            Some(token) => Ok((raw.status, token)),
            None => Err((
                Some(raw.status),
                format!("no token at {name} in the login response"),
            )),
        }
    }

    /// Paces, resolves (refusing any address outside the confirmation and
    /// pausing the target), and sends pinned to the checked addresses with no
    /// redirects followed and no proxy.
    #[allow(clippy::too_many_arguments)]
    async fn dispatch(
        &self,
        target: &SecurityTarget,
        conf: &Confirmation,
        gate: &Gate,
        run_id: &str,
        method: &str,
        url: &Url,
        headers: &BTreeMap<String, String>,
        body: Option<Vec<u8>>,
        content_type: Option<&str>,
        cred: Option<&Cred>,
    ) -> Result<Raw> {
        if let Some(why) = gate.stopped.lock().unwrap().clone() {
            return Err(Error::Conflict(why));
        }
        gate.limiter.wait().await;
        let name = &target.spec.name;
        let (host, addrs) =
            otto_netguard::resolve_checked_for(url.as_str(), target.spec.allow_private)
                .await
                .map_err(Error::Forbidden)?;
        if let Some(stray) = addrs.iter().find(|a| !conf.addresses.contains(&a.ip())) {
            targets::set_confirmation(&self.pool, &target.id, None, None).await?;
            return Err(Error::Conflict(format!(
                "{host} now resolves to {}, outside the confirmed addresses; target {name} is paused until it is confirmed again.",
                stray.ip()
            )));
        }
        let client = self.pinned_client(&target.id, &host, &addrs)?;
        let method = reqwest::Method::from_bytes(method.as_bytes())
            .map_err(|_| Error::Invalid(format!("invalid method {method}")))?;
        let mut rb = client
            .request(method, url.clone())
            .header(REVIEW_HEADER, run_id);
        for (k, v) in headers {
            rb = rb.header(k, v);
        }
        if let Some(ct) = content_type {
            rb = rb.header(CONTENT_TYPE, ct);
        }
        if let Some(cred) = cred {
            rb = rb.header(&cred.header, &cred.value);
        }
        if let Some(body) = body {
            rb = rb.body(body);
        }
        let mut resp = match rb.send().await {
            Ok(resp) => resp,
            Err(e) => {
                let errors = gate.errors.fetch_add(1, Ordering::SeqCst) + 1;
                if errors >= STOP_AFTER_ERRORS {
                    *gate.stopped.lock().unwrap() = Some(format!(
                        "Target {name} stopped after {errors} transport errors in a row."
                    ));
                }
                return Err(Error::Upstream(format!("{name}: {}", e.without_url())));
            }
        };
        gate.errors.store(0, Ordering::SeqCst);
        let status = resp.status().as_u16();
        gate.limiter.observe(status);
        let headers = resp.headers().clone();
        let mut body = Vec::new();
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| Error::Upstream(format!("{name}: {}", e.without_url())))?
        {
            body.extend_from_slice(&chunk[..chunk.len().min(READ_CAP - body.len())]);
            if body.len() >= READ_CAP {
                break;
            }
        }
        Ok(Raw {
            status,
            headers,
            body,
        })
    }
}

impl Gate {
    fn new(target: &SecurityTarget) -> Self {
        Self {
            version: target.updated_at.clone(),
            limiter: Limiter::new(target.spec.rate_rps),
            slots: Semaphore::new(target.spec.max_concurrency.max(1) as usize),
            errors: AtomicU32::new(0),
            stopped: Mutex::new(None),
        }
    }
}

/// A forged copy of a JWT the server must refuse.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tamper {
    /// The signature removed (`header.claims.`).
    StripSignature,
    /// The header replaced by `{"alg":"none","typ":"JWT"}`, no signature.
    AlgNone,
}

impl Tamper {
    /// `None` for an opaque (non-JWT) token.
    pub fn apply(self, token: &str) -> Option<String> {
        const NONE_HEADER: &str = "eyJhbGciOiJub25lIiwidHlwIjoiSldUIn0";
        jwt_parts(token)?;
        let (header, rest) = token.split_once('.')?;
        let claims = rest.split('.').next()?;
        Some(match self {
            Self::StripSignature => format!("{header}.{claims}."),
            Self::AlgNone => format!("{NONE_HEADER}.{claims}."),
        })
    }
}

/// `{{key}}` → `encode(value)`; unknown placeholders stay.
fn substitute(template: &str, pairs: &[(&str, &str)], encode: impl Fn(&str) -> String) -> String {
    pairs.iter().fold(template.to_string(), |acc, (k, v)| {
        acc.replace(&format!("{{{{{k}}}}}"), &encode(v))
    })
}

/// A JWT's decoded header and claims; `None` for an opaque token.
fn jwt_parts(token: &str) -> Option<(Value, Value)> {
    let mut parts = token.split('.');
    let (h, c, _sig) = (parts.next()?, parts.next()?, parts.next()?);
    let decode = |s: &str| {
        serde_json::from_slice::<Value>(&base64url(s)?)
            .ok()
            .filter(Value::is_object)
    };
    Some((decode(h)?, decode(c)?))
}

/// Unpadded base64url (padding tolerated).
pub(crate) fn base64url(s: &str) -> Option<Vec<u8>> {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD_INDIFFERENT
        .decode(s)
        .ok()
}

fn login_test_err(e: Error, status: Option<u16>) -> LoginTest {
    if matches!(e, Error::Internal(_)) {
        tracing::error!(error = %e, "security review test_login internal error");
    }
    LoginTest {
        ok: false,
        detail: e.public_message(),
        status,
        token_found_in: None,
        token_kind: None,
        length: 0,
        jwt: None,
    }
}

#[cfg(test)]
mod login_err_tests {
    use super::*;

    #[test]
    fn login_test_err_scrubs_internal_errors_and_strips_public_sentinel() {
        let internal = login_test_err(Error::Internal("/secret/path".into()), Some(500));
        assert!(!internal.ok);
        assert!(
            !internal.detail.contains("/secret/path"),
            "leaked: {}",
            internal.detail
        );

        let public = login_test_err(Error::internal_public("safe detail"), Some(502));
        assert!(!public.ok);
        assert_eq!(public.detail, "safe detail");
    }
}
