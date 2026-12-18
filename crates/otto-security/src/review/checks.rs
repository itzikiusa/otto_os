//! The daemon's deterministic checks on one confirmed target
//! (docs/design/security-review-flow.md §c): D3 reachability, D4 headers and
//! CORS, D5 the unauthenticated-vs-authenticated matrix, D6 the cross-account
//! matrix, D7 method tampering and D8 forged tokens — every request through
//! [`SecurityClient::send`] — plus Nuclei (D9) and ZAP (D10) authenticated
//! through a secret file / the environment. A check whose evidence is
//! conclusive sets the verdict itself ("confirmed by Otto", with its rule), so
//! the report stands without any agent.

use std::collections::{BTreeSet, HashSet};
use std::net::SocketAddr;
use std::path::Path;

use otto_core::{Error, Result};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use super::cases::Picks;
use super::probes::alike;
use super::profiles;
use super::send::{SecurityClient, SendOutcome, SendRequest, Tamper};
use super::targets::{self, Environment, SecurityTarget};
use crate::routes_discovery::DiscoveredEndpoint;
use crate::{Check, EngineRun, Finding, ScanSettings, SecurityScans, Severity};

/// The caller recorded in the request log for the daemon's own requests.
pub const CALLER: &str = "otto-security-job";
const MAX_ROUTES: usize = 200;
const MAX_HEADER_ROUTES: usize = 50;
const MAX_METHOD_ROUTES: usize = 20;
const MAX_ID_ROUTES: usize = 20;
const MAX_IDS: usize = 3;
const MAX_TOKEN_ROUTES: usize = 10;
const CORS_PROBE: &str = "https://otto-cors-probe.invalid";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Confirmed,
    Questionable,
    Dismissed,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct CheckFinding {
    /// `D4` … `D8`.
    pub check: &'static str,
    pub target: String,
    /// Set by a daemon verdict rule; `None` = unverified.
    pub verdict: Option<Verdict>,
    /// The rule that set the verdict.
    pub rule: String,
    pub request_ids: Vec<String>,
    pub finding: Finding,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct ChecksReport {
    pub findings: Vec<CheckFinding>,
    /// For the report's Coverage section.
    pub ran: Vec<String>,
    pub skipped: Vec<String>,
}

/// A concrete GET route's answers without a credential and as the primary.
struct Seen {
    path: String,
    auth_hint: bool,
    unauth: Option<SendOutcome>,
    auth: Option<SendOutcome>,
}

impl Seen {
    /// Answers only with a credential.
    fn guarded(&self) -> bool {
        self.unauth
            .as_ref()
            .is_some_and(|u| matches!(u.status, 401 | 403))
            && self.auth.as_ref().is_some_and(|a| ok(a.status))
    }
}

fn ok(status: u16) -> bool {
    (200..300).contains(&status)
}

/// Runs D3–D8 on `target` over `routes` (its discovered routes), as the
/// accounts the person picked for it (`picks`), never another profile.
pub async fn run(
    client: &SecurityClient,
    run_id: &str,
    target: &SecurityTarget,
    picks: &Picks,
    routes: &[DiscoveredEndpoint],
) -> Result<ChecksReport> {
    let mut job = Job {
        client,
        run_id,
        target,
        primary: picks.primary.clone(),
        report: ChecksReport::default(),
        refused: std::sync::Mutex::default(),
    };
    let base = Url::parse(&target.spec.base_url)
        .map(|u| u.path().to_string())
        .unwrap_or_else(|_| "/".into());
    let root = match job.send(None, "GET", &base, &[], None).await {
        Ok(root) => root,
        Err(e) => {
            job.skip(format!("D3–D8: {} did not answer: {e}", target.spec.name));
            return Ok(job.report);
        }
    };
    let mut seen = Vec::new();
    let mut paths = HashSet::new();
    for ep in routes
        .iter()
        .filter(|ep| ep.method == "GET" && concrete(&ep.path))
    {
        if seen.len() >= MAX_ROUTES || !paths.insert(ep.path.as_str()) {
            continue;
        }
        let unauth = job.send(None, "GET", &ep.path, &[], None).await.ok();
        let auth = match job.primary.clone() {
            Some(p) => job.send(Some(&p), "GET", &ep.path, &[], None).await.ok(),
            None => None,
        };
        seen.push(Seen {
            path: ep.path.clone(),
            auth_hint: ep.auth_hint.is_some(),
            unauth,
            auth,
        });
    }
    job.ran("D3");
    job.headers(&root, &seen).await;
    job.unauthenticated(&seen);
    job.methods(&seen).await;
    match (job.primary.clone(), picks.secondary.clone()) {
        (Some(p), Some(s)) => job.cross_account(routes, &seen, &p, &s).await,
        _ => job.skip("D6: needs a primary and a secondary profile".into()),
    }
    match job.primary.clone() {
        Some(p) => job.tokens(&seen, &p).await,
        None => job.skip("D8: needs a primary profile".into()),
    }
    Ok(job.report)
}

struct Job<'a> {
    client: &'a SecurityClient,
    run_id: &'a str,
    target: &'a SecurityTarget,
    primary: Option<String>,
    report: ChecksReport,
    /// Requests not sent since the last check closed, and the last reason.
    refused: std::sync::Mutex<(u32, String)>,
}

impl Job<'_> {
    async fn send(
        &self,
        profile: Option<&str>,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        tamper: Option<Tamper>,
    ) -> Result<SendOutcome> {
        let req = SendRequest {
            run_id: self.run_id.into(),
            caller: CALLER.into(),
            target_id: self.target.id.clone(),
            profile: profile.map(String::from),
            method: method.into(),
            path: path.into(),
            headers: headers
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            body: None,
            note: None,
        };
        let sent = self.client.send_tampered(req, tamper).await;
        if let Err(e) = &sent {
            let mut refused = self.refused.lock().unwrap();
            *refused = (refused.0 + 1, e.to_string());
        }
        sent
    }

    fn skip(&mut self, why: String) {
        self.report.skipped.push(why);
    }

    /// The Coverage line for `check`'s requests that were not sent (budget,
    /// excluded path, a stopped target, …), so a partial check never reads as
    /// complete.
    fn tally(&mut self, check: &str) {
        let (count, why) = std::mem::take(&mut *self.refused.lock().unwrap());
        if count > 0 {
            self.skip(format!("{check}: {count} request(s) not sent, last: {why}"));
        }
    }

    fn ran(&mut self, check: &str) {
        self.tally(check);
        self.report.ran.push(check.into());
    }

    fn expected(&self, method: &str, status: u16) -> bool {
        self.target
            .spec
            .expected
            .iter()
            .any(|e| e.method.eq_ignore_ascii_case(method) && e.status == status)
    }

    #[allow(clippy::too_many_arguments)]
    fn found(
        &mut self,
        check: &'static str,
        verdict: Option<(Verdict, &str)>,
        rule: &str,
        severity: Severity,
        path: &str,
        title: String,
        evidence: Vec<&SendOutcome>,
    ) {
        let url = self
            .target
            .spec
            .scoped_url(path, false)
            .map_or_else(|_| path.to_string(), |u| u.to_string());
        let identity = format!("review\0{}\0{rule}\0{url}", self.target.id);
        let (fix, cwe) = match rule {
            "review.unauthenticated-route" => (
                "Put the route behind the authentication middleware its group uses, or document it as public.",
                "CWE-306",
            ),
            "review.cross-account-read" => (
                "Check that the object belongs to the caller before returning it.",
                "CWE-639",
            ),
            "review.forged-token-accepted" => (
                "Verify the token signature with a fixed algorithm allowlist; reject alg none.",
                "CWE-347",
            ),
            "review.cors-reflected-origin" => (
                "Allow only an explicit list of origins when credentials are allowed.",
                "CWE-942",
            ),
            _ => (
                "Answer every method consistently, and authenticate HEAD and OPTIONS like GET.",
                "CWE-650",
            ),
        };
        self.report.findings.push(CheckFinding {
            check,
            target: self.target.spec.name.clone(),
            verdict: verdict.map(|(v, _)| v),
            rule: verdict.map(|(_, r)| r.to_string()).unwrap_or_default(),
            request_ids: evidence.iter().map(|o| o.request_id.clone()).collect(),
            finding: Finding {
                fingerprint: hex::encode(Sha256::digest(identity.as_bytes())),
                engine: "otto-security-review".into(),
                check: Check::Dast,
                severity,
                root: self.target.spec.repo_path.clone(),
                path: url,
                line: None,
                end_line: None,
                sarif_source: None,
                rule: rule.into(),
                description: title.clone(),
                title,
                fix: fix.into(),
                cve_ids: Vec::new(),
                cwe_ids: vec![cwe.into()],
                package_name: None,
                installed_version: None,
                fixed_version: None,
                references: Vec::new(),
                original_severity: None,
                relevance: None,
                mitigation_reason: None,
                reachability: None,
                suppressions: Vec::new(),
            },
        });
    }

    /// D4: the passive header audit on the base and up to 50 routes (one
    /// finding per rule), and CORS with a foreign `Origin`.
    async fn headers(&mut self, root: &SendOutcome, seen: &[Seen]) {
        let repo = Path::new(&self.target.spec.repo_path);
        let mut rules = HashSet::new();
        let base = Url::parse(&self.target.spec.base_url).map(|u| u.path().to_string());
        let answers = std::iter::once((base.unwrap_or_default(), root)).chain(
            seen.iter()
                .filter_map(|s| Some((s.path.clone(), s.auth.as_ref().or(s.unauth.as_ref())?)))
                .take(MAX_HEADER_ROUTES),
        );
        let mut found = Vec::new();
        for (path, answer) in answers {
            let Ok(url) = self.target.spec.scoped_url(&path, false) else {
                continue;
            };
            for f in crate::passive::inspect_headers(repo, &url, &header_map(answer)) {
                if rules.insert(f.rule.clone()) {
                    found.push(CheckFinding {
                        check: "D4",
                        target: self.target.spec.name.clone(),
                        verdict: None,
                        rule: String::new(),
                        request_ids: vec![answer.request_id.clone()],
                        finding: f,
                    });
                }
            }
        }
        self.report.findings.extend(found);
        let path = root_path(&self.target.spec.base_url);
        let primary = self.primary.clone();
        if let Ok(o) = self
            .send(
                primary.as_deref(),
                "GET",
                &path,
                &[("origin", CORS_PROBE)],
                None,
            )
            .await
        {
            let h = |k: &str| o.headers.get(k).map(|v| v.trim().to_ascii_lowercase());
            if h("access-control-allow-origin").as_deref() == Some(CORS_PROBE)
                && h("access-control-allow-credentials").as_deref() == Some("true")
            {
                let title = format!("{path} reflects a foreign Origin and allows credentials");
                self.found(
                    "D4",
                    None,
                    "review.cors-reflected-origin",
                    Severity::High,
                    &path,
                    title,
                    vec![&o],
                );
            }
        }
        self.ran("D4");
    }

    /// D5: a route answering 2xx without a credential, in a path group that
    /// needs one elsewhere (or with an auth hint in the code). The same answer
    /// as with the credential confirms it.
    fn unauthenticated(&mut self, seen: &[Seen]) {
        let group = |p: &str| {
            p.trim_start_matches('/')
                .split('/')
                .next()
                .unwrap_or("")
                .to_string()
        };
        let guarded: HashSet<String> = seen
            .iter()
            .filter(|s| s.guarded())
            .map(|s| group(&s.path))
            .collect();
        for s in seen {
            let Some(u) = s.unauth.as_ref().filter(|u| ok(u.status)) else {
                continue;
            };
            if !(guarded.contains(&group(&s.path)) || s.auth_hint) {
                continue;
            }
            let same = s.auth.as_ref().filter(|a| ok(a.status) && alike(a, u));
            let verdict = same.map(|_| {
                (
                    Verdict::Confirmed,
                    "D5: answered 2xx without a credential exactly as with one, while its path group requires a login",
                )
            });
            let title = format!("{} answers {} without a credential", s.path, u.status);
            let evidence = std::iter::once(u).chain(same).collect();
            self.found(
                "D5",
                verdict,
                "review.unauthenticated-route",
                Severity::High,
                &s.path,
                title,
                evidence,
            );
        }
        self.ran("D5");
    }

    /// D7: HEAD must answer like GET, and OPTIONS must not open a route GET
    /// keeps closed. The target's `expected` behaviours are not reported.
    async fn methods(&mut self, seen: &[Seen]) {
        let profile = self.primary.clone();
        for s in seen.iter().take(MAX_METHOD_ROUTES) {
            let (who, get) = match (&profile, &s.auth, &s.unauth) {
                (Some(p), Some(a), _) => (Some(p.as_str()), a),
                (_, _, Some(u)) => (None, u),
                _ => continue,
            };
            if let Ok(head) = self.send(who, "HEAD", &s.path, &[], None).await {
                if head.status != get.status && !self.expected("HEAD", head.status) {
                    let bypass = matches!(get.status, 401 | 403) && ok(head.status);
                    let severity = if bypass {
                        Severity::High
                    } else {
                        Severity::Low
                    };
                    let title = format!(
                        "HEAD {} answers {} while GET answers {}",
                        s.path, head.status, get.status
                    );
                    self.found(
                        "D7",
                        None,
                        "review.method-head-mismatch",
                        severity,
                        &s.path,
                        title,
                        vec![get, &head],
                    );
                }
            }
            if matches!(get.status, 401 | 403) {
                if let Ok(o) = self.send(who, "OPTIONS", &s.path, &[], None).await {
                    if ok(o.status)
                        && !o.body.trim().is_empty()
                        && !self.expected("OPTIONS", o.status)
                    {
                        let title = format!(
                            "OPTIONS {} answers {} with a body while GET answers {}",
                            s.path, o.status, get.status
                        );
                        self.found(
                            "D7",
                            None,
                            "review.method-options-bypass",
                            Severity::High,
                            &s.path,
                            title,
                            vec![get, &o],
                        );
                    }
                }
            }
        }
        self.ran("D7");
    }

    /// D6: IDs the primary's own (login-only) lists hold and the secondary's
    /// do not, read on each one-ID route as both; the secondary getting the
    /// primary's object confirms it.
    async fn cross_account(
        &mut self,
        routes: &[DiscoveredEndpoint],
        seen: &[Seen],
        p: &str,
        s: &str,
    ) {
        let lists: Vec<&Seen> = seen.iter().filter(|x| x.guarded()).collect();
        let mut mine = BTreeSet::new();
        let mut theirs = BTreeSet::new();
        for l in &lists {
            let before = mine.len();
            ids(&json(l.auth.as_ref().unwrap()), &mut mine);
            if mine.len() > before {
                if let Ok(o) = self.send(Some(s), "GET", &l.path, &[], None).await {
                    if ok(o.status) {
                        ids(&json(&o), &mut theirs);
                    }
                }
            }
        }
        let owned: Vec<String> = mine.difference(&theirs).take(MAX_IDS).cloned().collect();
        let mut templates = Vec::new();
        for ep in routes.iter().filter(|ep| ep.method == "GET") {
            if let Some(t) = one_id(&ep.path).filter(|t| !templates.contains(t)) {
                templates.push(t);
            }
        }
        templates.truncate(MAX_ID_ROUTES);
        if owned.is_empty() || templates.is_empty() {
            self.tally("D6");
            self.skip("D6: no one-ID route or no ID only the primary owns".into());
            return;
        }
        for (before, after) in &templates {
            for id in &owned {
                let path = format!(
                    "{before}{}{after}",
                    percent_encoding::utf8_percent_encode(id, percent_encoding::NON_ALPHANUMERIC)
                );
                let Ok(a) = self.send(Some(p), "GET", &path, &[], None).await else {
                    continue;
                };
                if !ok(a.status) {
                    continue;
                }
                let Ok(b) = self.send(Some(s), "GET", &path, &[], None).await else {
                    continue;
                };
                if ok(b.status) && alike(&a, &b) {
                    let title = format!("{s} reads {p}'s object at {path}");
                    let rule = "D6: the secondary account received the primary's object (same answer, an ID only the primary's lists hold)";
                    self.found(
                        "D6",
                        Some((Verdict::Confirmed, rule)),
                        "review.cross-account-read",
                        Severity::High,
                        &path,
                        title,
                        vec![&a, &b],
                    );
                    break;
                }
            }
        }
        self.ran("D6");
    }

    /// D8: the primary's token, signature stripped and as `alg: none`, on up
    /// to 10 login-only routes; answered like the real one confirms it.
    async fn tokens(&mut self, seen: &[Seen], p: &str) {
        let guarded: Vec<&Seen> = seen
            .iter()
            .filter(|s| s.guarded())
            .take(MAX_TOKEN_ROUTES)
            .collect();
        if guarded.is_empty() {
            self.skip("D8: no route answers only with a credential".into());
            return;
        }
        for tamper in [Tamper::AlgNone, Tamper::StripSignature] {
            for s in &guarded {
                let real = s.auth.as_ref().unwrap();
                match self.send(Some(p), "GET", &s.path, &[], Some(tamper)).await {
                    Err(Error::Invalid(why)) => {
                        self.skip(format!("D8: {why}"));
                        return;
                    }
                    Ok(o) if ok(o.status) && alike(&o, real) => {
                        let how = match tamper {
                            Tamper::AlgNone => "an alg: none copy",
                            Tamper::StripSignature => "a signature-stripped copy",
                        };
                        let title = format!("{} accepts {how} of {p}'s token", s.path);
                        let rule = "D8: a forged token was answered exactly like the real one";
                        self.found(
                            "D8",
                            Some((Verdict::Confirmed, rule)),
                            "review.forged-token-accepted",
                            Severity::Critical,
                            &s.path,
                            title,
                            vec![real, &o],
                        );
                        break;
                    }
                    _ => {}
                }
            }
        }
        self.ran("D8");
    }
}

/// The base URL's path (`/` for a bare origin).
fn root_path(base_url: &str) -> String {
    Url::parse(base_url)
        .map(|u| u.path().to_string())
        .unwrap_or_else(|_| "/".into())
}

fn concrete(path: &str) -> bool {
    path.starts_with('/') && !path.contains([':', '{', '*', '<'])
}

/// A route with exactly one ID segment (`{id}`, `:id`, `<id>`), split around it.
fn one_id(path: &str) -> Option<(String, String)> {
    let segs: Vec<&str> = path.split('/').collect();
    let is_param = |s: &str| {
        s.starts_with(':')
            || (s.starts_with('{') && s.ends_with('}'))
            || (s.starts_with('<') && s.ends_with('>'))
    };
    let at: Vec<usize> = (0..segs.len()).filter(|i| is_param(segs[*i])).collect();
    let [i] = at.as_slice() else {
        return None;
    };
    if path.contains('*') {
        return None;
    }
    let before = segs[..*i].join("/") + "/";
    let after = segs[i + 1..]
        .iter()
        .map(|s| format!("/{s}"))
        .collect::<String>();
    Some((before, after))
}

fn json(o: &SendOutcome) -> Value {
    serde_json::from_str(&o.body).unwrap_or_default()
}

/// Scalar values of `id` / `*_id` / `*Id` keys, anywhere in `v`.
fn ids(v: &Value, out: &mut BTreeSet<String>) {
    match v {
        Value::Array(items) => items.iter().for_each(|i| ids(i, out)),
        Value::Object(map) => {
            for (k, v) in map {
                let id_key = k == "id" || k.ends_with("_id") || k.ends_with("Id");
                match v {
                    Value::Number(n) if id_key => {
                        out.insert(n.to_string());
                    }
                    Value::String(s) if id_key && !s.is_empty() => {
                        out.insert(s.clone());
                    }
                    _ => ids(v, out),
                }
            }
        }
        _ => {}
    }
}

/// The redacted answer's headers for [`crate::passive::inspect_headers`];
/// `Set-Cookie` values are redacted, so cookie attributes are not judged here.
fn header_map(o: &SendOutcome) -> HeaderMap {
    o.headers
        .iter()
        .filter(|(k, _)| !k.eq_ignore_ascii_case("set-cookie"))
        .filter_map(|(k, v)| {
            Some((
                HeaderName::from_bytes(k.as_bytes()).ok()?,
                HeaderValue::from_str(v).ok()?,
            ))
        })
        .collect()
}

/// The target as the IDE scan engines take it, and its confirmed addresses.
fn engine_target(
    target: &SecurityTarget,
) -> Result<(crate::passive::Target, Vec<std::net::IpAddr>)> {
    let conf = target.live_confirmation()?;
    let (_, public) = crate::passive::parse_url(&target.spec.base_url)?;
    Ok((
        crate::passive::Target {
            run_config_id: target.id.clone(),
            url: target.spec.base_url.clone(),
            allow_public: public,
            scheduled: false,
            confirmed_at: conf.confirmed_at.clone(),
        },
        conf.addresses.clone(),
    ))
}

/// The credential header of the run's picked primary (none: no login).
async fn picked_header(
    client: &SecurityClient,
    run_id: &str,
    target: &SecurityTarget,
    picks: &Picks,
) -> Result<Option<(String, String)>> {
    match &picks.primary {
        Some(name) => Ok(Some(client.auth_header(run_id, &target.id, name).await?)),
        None => Ok(None),
    }
}

/// Refuses an engine spawn whose addresses left the confirmation.
fn inside(allowed: &[std::net::IpAddr], addrs: &[SocketAddr]) -> Result<()> {
    if addrs.iter().all(|a| allowed.contains(&a.ip())) {
        Ok(())
    } else {
        Err(Error::Conflict(
            "The host resolves outside the confirmed addresses; confirm the target again.".into(),
        ))
    }
}

/// Why D9/D10 may not run on `target`: Nuclei templates and the ZAP spider
/// (forms) send POST and other unsafe methods, outside `send`'s method,
/// budget and log guard, so they run only where unsafe methods are opted in
/// and never on production.
pub fn engines_refused(target: &SecurityTarget) -> Option<String> {
    let why = if target.spec.environment == Environment::Production {
        "a production target"
    } else if !target.spec.unsafe_methods_ok {
        "the target allows safe methods only"
    } else {
        return None;
    };
    Some(format!(
        "D9 Nuclei / D10 ZAP: {why}, and their templates and spider send unsafe methods outside the request guard"
    ))
}

/// Every profile's logout paths on `target`.
async fn logout_paths(client: &SecurityClient, target: &SecurityTarget) -> Result<Vec<String>> {
    let all = profiles::list(&client.pool, &target.id).await?;
    Ok(all.into_iter().flat_map(|p| p.spec.logout_paths).collect())
}

/// May D9/D10 request `path`: in the target's scope (origin, base path,
/// outside its excludes) and no profile's logout path.
fn engine_may_request(target: &SecurityTarget, logouts: &[String], path: &str) -> bool {
    target.spec.scoped_url(path, true).is_ok() && !targets::matches_any(logouts, path)
}

/// `spec` with only the paths [`engine_may_request`] allows, for ZAP's import.
pub(crate) fn engine_openapi(target: &SecurityTarget, logouts: &[String], spec: &Value) -> Value {
    let mut spec = spec.clone();
    if let Some(paths) = spec.get_mut("paths").and_then(Value::as_object_mut) {
        paths.retain(|path, _| engine_may_request(target, logouts, path));
    }
    spec
}

/// D9: Nuclei on the target and the `paths` it may request, as the run's
/// picked primary (secret file; none picked: no login), at the target's
/// rate, pinned to the confirmed addresses.
#[allow(clippy::too_many_arguments)]
pub async fn nuclei(
    scans: &SecurityScans,
    client: &SecurityClient,
    run_id: &str,
    target: &SecurityTarget,
    picks: &Picks,
    root: &Path,
    paths: &[String],
    settings: &ScanSettings,
    cancel: &CancellationToken,
) -> Result<(EngineRun, Vec<Finding>)> {
    if let Some(why) = engines_refused(target) {
        return Err(Error::Forbidden(why));
    }
    let (legacy, allowed) = engine_target(target)?;
    let logouts = logout_paths(client, target).await?;
    let paths: Vec<String> = (paths.iter())
        .filter(|p| engine_may_request(target, &logouts, p))
        .cloned()
        .collect();
    let review = crate::dast::Review {
        auth: picked_header(client, run_id, target, picks).await?,
        rate: target.spec.rate_rps.ceil().max(1.0) as u32,
        concurrency: target.spec.max_concurrency.max(1),
    };
    let verify = |addrs: Vec<SocketAddr>| {
        let checked = inside(&allowed, &addrs);
        async move { checked }
    };
    crate::dast::run_review(
        &scans.dast,
        &legacy,
        root,
        &paths,
        settings,
        cancel,
        verify,
        &review,
    )
    .await
}

/// D10: the ZAP baseline (or safe API scan) as the run's picked primary, its
/// header passed through the environment, never requesting the target's
/// excludes or any profile's logout paths, at the target's rate.
#[allow(clippy::too_many_arguments)]
pub async fn zap(
    scans: &SecurityScans,
    client: &SecurityClient,
    run_id: &str,
    target: &SecurityTarget,
    picks: &Picks,
    root: &Path,
    openapi: Option<&Value>,
    settings: &ScanSettings,
    cancel: &CancellationToken,
) -> Result<(EngineRun, Vec<Finding>)> {
    if let Some(why) = engines_refused(target) {
        return Err(Error::Forbidden(why));
    }
    let (legacy, allowed) = engine_target(target)?;
    let logouts = logout_paths(client, target).await?;
    let openapi = openapi.map(|spec| engine_openapi(target, &logouts, spec));
    let mut excludes = target.spec.path_excludes.clone();
    excludes.extend(logouts);
    let review = crate::zap::Review {
        auth: picked_header(client, run_id, target, picks).await?,
        excludes,
        rate: target.spec.rate_rps.ceil().max(1.0) as u32,
    };
    let verify = |addrs: Vec<SocketAddr>| {
        let checked = inside(&allowed, &addrs);
        async move { checked }
    };
    crate::zap::run_authenticated(
        &scans.toolchains,
        &legacy,
        root,
        openapi.as_ref(),
        settings,
        cancel,
        verify,
        Some(&review),
    )
    .await
}
